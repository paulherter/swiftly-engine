//! "Löschen anfragen": whoever may not delete asks for it. Nothing in here deletes a file: saying yes goes through
//! `title_delete`, with its preview and its list, for administrators alone.
//!
//! - Asking needs the right ([`engine_domain::requests::RequestRights::may_ask_delete`]) and a title the person may see.
//! - A person sees what they asked for, who manages requests sees all of it with the names. A title that is closed to the reader is
//!   `NotFound` and in no list, for managers and administrators as well.
//! - Declining: who manages requests. Saying yes, and saying that it was done by hand: administrators.
//! - An entry is over once what was asked for has left the library, also when an administrator deleted it without looking here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, MutexGuard, PoisonError};

use engine_domain::delete_asks::{
    DeleteAsk, DeleteAskRepo, DeleteAskState, DeleteAsker, DeleteDecision, DeleteKind, MAX_REASON,
    MusicTitle,
};
use engine_domain::requests::LibraryTitle;
use engine_domain::{EngineError, Event, Id, Result};

use super::title_delete::{Refusal, Sight, TitleDeleted};
use super::{Actor, Requests, new_id, user_names};

/// What a person asks for.
#[derive(Debug, Clone)]
pub struct NewDeleteAsk {
    pub item: Id,
    /// Empty: the whole title.
    pub seasons: Vec<u32>,
    pub reason: Option<String>,
}

/// What is asked about, as the library has it.
struct Asked {
    /// The first one is the item itself, the others are the same title in other libraries. Of music none.
    titles: Vec<LibraryTitle>,
    music: Option<MusicTitle>,
}

impl Asked {
    fn ids(&self) -> Vec<Id> {
        let music = self.music.iter().map(|m| m.id);
        self.titles.iter().map(|t| t.id).chain(music).collect()
    }
}

/// Nobody decides about the entry while its title is being deleted.
pub struct Claim {
    all: Requests,
    ask: Id,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.all.deciding().remove(&self.ask);
    }
}

fn words(field: &'static str, text: Option<&str>) -> Result<Option<String>> {
    let text = text.unwrap_or_default().trim();
    if text.chars().count() > MAX_REASON {
        return Err(EngineError::invalid(field, "too long"));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

fn over() -> EngineError {
    EngineError::invalid("state", "it is decided or taken back already, reload it")
}

/// "Done by hand" was pressed while the files are there.
pub const STILL_THERE: &str = "still_there";

/// The name is gone, and the folder of the library is there to say so: one without anything in it looks like a disk that is away.
fn is_gone(path: &Path, roots: &[PathBuf]) -> bool {
    let away = matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound);
    let stands = |r: &PathBuf| std::fs::read_dir(r).is_ok_and(|mut l| l.next().is_some());
    away && roots.iter().any(|r| path.starts_with(r) && stands(r))
}

impl Requests {
    /// Gives the service its storage for these.
    #[must_use]
    pub fn with_delete_asks(mut self, repo: Arc<dyn DeleteAskRepo>) -> Self {
        self.delete_asks = Some(repo);
        self
    }

    /// Whether people can ask for it here at all: this version deletes titles, and the storage is there. No Radarr or Sonarr is
    /// needed, an administrator can take a title away by hand.
    pub fn takes_delete_asks(&self) -> bool {
        self.released.delete_title && self.delete_asks.is_some()
    }

    fn ask_repo(&self) -> Result<&Arc<dyn DeleteAskRepo>> {
        self.delete_asks
            .as_ref()
            .filter(|_| self.released.delete_title)
            .ok_or(EngineError::NotFound)
    }

    fn deciding(&self) -> MutexGuard<'_, BTreeSet<Id>> {
        self.deciding.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell_ask(&self, ask: Id) {
        self.c.sink.emit(Event::DeleteAskChanged { ask });
    }

    /// Of these entries the ones with a copy the reader may open, each with that copy: their own first.
    fn open_to(&self, a: &Actor, asks: Vec<DeleteAsk>, sight: &Sight) -> Result<Vec<DeleteAsk>> {
        let copies = |x: &DeleteAsk| -> Vec<Id> {
            let own = x.asked_by(a.id).map(|p| p.item_id);
            let others = x.people.iter().map(|p| p.item_id);
            own.into_iter().chain([x.item_id]).chain(others).collect()
        };
        let all: BTreeSet<Id> = asks.iter().flat_map(copies).collect();
        let closed = sight(&all.into_iter().collect::<Vec<_>>())?;
        let closed: BTreeSet<Id> = closed.into_iter().collect();
        let shown = asks.into_iter().filter_map(|mut x| {
            x.item_id = copies(&x).into_iter().find(|id| !closed.contains(id))?;
            Some(x)
        });
        Ok(shown.collect())
    }

    /// An entry this person may know of.
    fn visible_ask(&self, a: &Actor, id: Id, sight: &Sight) -> Result<DeleteAsk> {
        let ask = self.ask_repo()?.get(id)?;
        if ask.asked_by(a.id).is_none() && !self.rights(a)?.manage() {
            return Err(EngineError::NotFound);
        }
        self.open_to(a, vec![ask], sight)?
            .pop()
            .ok_or(EngineError::NotFound)
    }

    pub fn delete_ask(&self, a: &Actor, id: Id, sight: &Sight) -> Result<DeleteAsk> {
        self.visible_ask(a, id, sight)
    }

    /// The names of who asked, for who manages the requests; empty for everybody else.
    pub fn asker_names(&self, a: &Actor, asks: &[DeleteAsk]) -> Result<HashMap<Id, String>> {
        if !self.rights(a)?.manage() {
            return Ok(HashMap::new());
        }
        let ids = asks.iter().flat_map(|x| &x.people).map(|p| p.user_id);
        Ok(user_names(&*self.c.users, ids))
    }

    async fn asked(&self, item: Id, sight: &Sight) -> std::result::Result<Asked, Refusal> {
        match self.titles_of(item, sight).await {
            Ok(titles) => Ok(Asked {
                titles,
                music: None,
            }),
            Err(Refusal::Engine(EngineError::NotFound)) => {
                let sight = Arc::clone(sight);
                let music = self.blocking(move |s| s.open_music(item, &sight)).await?;
                Ok(Asked {
                    titles: Vec::new(),
                    music: Some(music),
                })
            }
            Err(e) => Err(e),
        }
    }

    fn open_music(&self, item: Id, sight: &Sight) -> Result<MusicTitle> {
        if sight(&[item])?.contains(&item) {
            return Err(EngineError::NotFound);
        }
        let found = self.cleanup_repo()?.music_title(item)?;
        let mut music = found.ok_or(EngineError::NotFound)?;
        // An album or a song in it may be closed to them, though the artist is not.
        let all: BTreeSet<Id> = music.files.iter().flat_map(|f| f.items.clone()).collect();
        let closed = sight(&all.into_iter().collect::<Vec<_>>())?;
        let n = music.files.len();
        music
            .files
            .retain(|f| !f.items.iter().any(|i| closed.contains(i)));
        music.more = music.files.len() < n;
        Ok(music)
    }

    /// The music an entry is about with its files, for an administrator.
    pub fn music_of_ask(&self, a: &Actor, id: Id, sight: &Sight) -> Result<MusicTitle> {
        let ask = self.visible_ask(a, id, sight)?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if !ask.kind.is_music() {
            return Err(EngineError::NotFound);
        }
        self.open_music(ask.item_id, sight)
    }

    /// The same, and until the claim is dropped nobody else decides about the entry.
    pub fn claim_music(&self, a: &Actor, id: Id, sight: &Sight) -> Result<(MusicTitle, Claim)> {
        let music = self.music_of_ask(a, id, sight)?;
        let mut busy = self.deciding();
        let ask = self.ask_repo()?.get(id)?;
        if ask.state != DeleteAskState::Open || !busy.insert(id) {
            return Err(over());
        }
        drop(busy);
        let all = self.clone();
        Ok((music, Claim { all, ask: id }))
    }

    /// These files are gone from the disk. The entry is over when nothing of what was asked for is left; else it stays open.
    pub fn music_deleted(
        &self,
        a: &Actor,
        claim: Claim,
        music: &MusicTitle,
        gone: &[Id],
        sight: &Sight,
    ) -> Result<DeleteAsk> {
        let (id, now) = (claim.ask, self.now());
        self.cleanup_repo()?.mark_gone(gone, now)?;
        drop(claim);
        if self.cleanup_repo()?.music_title(music.id)?.is_none() {
            return self.decide_ask(a, id, DeleteAskState::Deleted, None, sight);
        }
        self.visible_ask(a, id, sight)
    }

    /// The newest entry of this title the person asked in, and whether they may ask.
    pub async fn delete_ask_of(
        &self,
        a: &Actor,
        item: Id,
        sight: &Sight,
    ) -> std::result::Result<(bool, Option<DeleteAsk>), Refusal> {
        self.ask_repo()?;
        let ids = self.asked(item, sight).await?.ids();
        let who = *a;
        let out = self.blocking(move |s| {
            let may = s.rights(&who)?.may_ask_delete();
            let mut ask = s.ask_repo()?.of_title(&ids, who.id)?;
            if let Some(x) = &mut ask {
                x.item_id = item;
            }
            Ok::<_, EngineError>((may, ask))
        });
        Ok(out.await?)
    }

    pub async fn ask_to_delete(
        &self,
        a: &Actor,
        n: NewDeleteAsk,
        sight: &Sight,
    ) -> std::result::Result<DeleteAsk, Refusal> {
        self.ask_repo()?;
        if !self.rights(a)?.may_ask_delete() {
            return Err(EngineError::Forbidden.into());
        }
        self.throttle_ask(a)?;
        let asked = self.asked(n.item, sight).await?;
        let (who, sight) = (*a, Arc::clone(sight));
        let out = self.blocking(move |s| s.store_ask(&who, &n, &asked, &sight));
        Ok(out.await?)
    }

    fn store_ask(
        &self,
        a: &Actor,
        n: &NewDeleteAsk,
        asked: &Asked,
        sight: &Sight,
    ) -> Result<DeleteAsk> {
        let reason = words("reason", n.reason.as_deref())?;
        let (item_id, kind, title, artist, year, tmdb_id) =
            match (asked.titles.first(), &asked.music) {
                (Some(t), _) => (
                    t.id,
                    t.kind.into(),
                    t.title.clone(),
                    None,
                    t.year,
                    t.tmdb_id,
                ),
                (None, Some(m)) => (
                    m.id,
                    m.kind,
                    m.title.clone(),
                    m.artist.clone(),
                    m.year,
                    None,
                ),
                (None, None) => return Err(EngineError::NotFound),
            };
        let seasons: BTreeSet<u32> = n.seasons.iter().copied().collect();
        if !seasons.is_empty() {
            let odd = |why: &str| Err(EngineError::invalid("seasons", why));
            if kind != DeleteKind::Tv {
                return odd("only a series has some");
            }
            let here = self.seasons_to_ask(&asked.titles, sight)?;
            if !seasons.is_subset(&here) {
                return odd("a season is not here");
            }
        }
        let now = self.now();
        let new = DeleteAsk {
            id: new_id(),
            item_id,
            kind,
            artist,
            tmdb_id,
            title,
            year,
            state: DeleteAskState::Open,
            answer: None,
            decided_by: None,
            created_at: now,
            updated_at: now,
            people: vec![DeleteAsker {
                user_id: a.id,
                item_id,
                seasons: seasons.into_iter().collect(),
                reason,
                at: now,
            }],
        };
        let same = asked.ids();
        let (ask, _) = self.ask_repo()?.ask(&new, &same)?;
        self.tell_ask(ask.id);
        self.visible_ask(a, ask.id, sight)
    }

    /// The seasons with something to play that the reader may see.
    fn seasons_to_ask(&self, titles: &[LibraryTitle], sight: &Sight) -> Result<BTreeSet<u32>> {
        let mut by_item: BTreeMap<Id, u32> = BTreeMap::new();
        for f in self.live_files(titles)? {
            by_item.extend(f.file.season.map(|n| (f.item, n)));
        }
        let all: Vec<Id> = by_item.keys().copied().collect();
        for id in sight(&all)? {
            by_item.remove(&id);
        }
        Ok(by_item.into_values().collect())
    }

    fn live_files(
        &self,
        titles: &[LibraryTitle],
    ) -> Result<Vec<engine_domain::requests::TitleFile>> {
        let ids: Vec<Id> = titles.iter().map(|t| t.id).collect();
        let mut l = self.cleanup_repo()?.title_files(&ids)?;
        l.retain(|f| !f.missing && !f.extra);
        Ok(l)
    }

    /// Newest first, and how many there are in all. Who manages requests reads everybody's, unless `own`.
    pub fn list_delete_asks(
        &self,
        a: &Actor,
        state: Option<DeleteAskState>,
        (own, music): (bool, bool),
        (skip, take): (usize, usize),
        sight: &Sight,
    ) -> Result<(Vec<DeleteAsk>, usize)> {
        let all = !own && self.rights(a)?.manage();
        let mut l = self.ask_repo()?.list(state, (!all).then_some(a.id))?;
        l.retain(|x| music || !x.kind.is_music());
        let l = self.open_to(a, l, sight)?;
        let total = l.len();
        Ok((l.into_iter().skip(skip).take(take).collect(), total))
    }

    pub fn withdraw_delete_ask(&self, a: &Actor, id: Id, sight: &Sight) -> Result<DeleteAsk> {
        let ask = self.visible_ask(a, id, sight)?;
        if ask.asked_by(a.id).is_none() {
            return Err(EngineError::Forbidden);
        }
        {
            let busy = self.deciding();
            if busy.contains(&id) || !self.ask_repo()?.withdraw(id, a.id, self.now())? {
                return Err(over());
            }
        }
        self.tell_ask(id);
        self.left_ask(ask)
    }

    /// What the person reads after they took it back: of an entry that goes on with others only their own part.
    fn left_ask(&self, mut was: DeleteAsk) -> Result<DeleteAsk> {
        was.state = DeleteAskState::Withdrawn;
        was.updated_at = self.now();
        Ok(was)
    }

    pub fn decline_delete_ask(
        &self,
        a: &Actor,
        id: Id,
        reason: Option<&str>,
        sight: &Sight,
    ) -> Result<DeleteAsk> {
        self.visible_ask(a, id, sight)?;
        if !self.rights(a)?.manage() {
            return Err(EngineError::Forbidden);
        }
        let answer = words("reason", reason)?;
        self.decide_ask(a, id, DeleteAskState::Declined, answer, sight)
    }

    /// An administrator took the title away by hand. Whoever asked reads that it was deleted: so it has to be gone.
    pub fn delete_ask_done(&self, a: &Actor, id: Id, sight: &Sight) -> Result<DeleteAsk> {
        let ask = self.visible_ask(a, id, sight)?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if ask.state == DeleteAskState::Open && self.still_there(&ask)? {
            return Err(EngineError::Conflict {
                code: STILL_THERE,
                message: "Die Dateien sind noch da.".into(),
            });
        }
        self.decide_ask(a, id, DeleteAskState::Deleted, None, sight)
    }

    /// A file of what was asked for is on the disk, or nobody can tell because the disk is away.
    fn still_there(&self, ask: &DeleteAsk) -> Result<bool> {
        let repo = self.cleanup_repo()?;
        if ask.kind.is_music() {
            let files = repo.music_title(ask.item_id)?.map(|m| m.files);
            let mut files = files.unwrap_or_default().into_iter();
            return Ok(files.any(|f| !is_gone(&f.path, &f.roots)));
        }
        let wanted = ask.seasons();
        let meant = |n: Option<u32>| wanted.is_empty() || n.is_none_or(|n| wanted.contains(&n));
        let live = self.live_files(&repo.title(ask.item_id)?)?;
        let mut live = live.into_iter().filter(|f| meant(f.file.season));
        Ok(live.any(|f| !is_gone(&f.file.path, &f.file.roots)))
    }

    fn decide_ask(
        &self,
        a: &Actor,
        id: Id,
        state: DeleteAskState,
        answer: Option<String>,
        sight: &Sight,
    ) -> Result<DeleteAsk> {
        let d = DeleteDecision {
            state,
            answer,
            by: a.id,
            at: self.now(),
        };
        {
            let busy = self.deciding();
            if busy.contains(&id) || !self.ask_repo()?.decide(id, &d)? {
                return Err(over());
            }
        }
        self.tell_ask(id);
        self.visible_ask(a, id, sight)
    }

    /// Yes: deletes what the administrator confirmed in the preview of the title, as [`Requests::delete_title`] does. The entry is over
    /// when nothing of what was asked for is left; else it stays open.
    pub async fn approve_delete_ask(
        &self,
        a: &Actor,
        id: Id,
        (seen, parts, files): (&str, &[String], &[String]),
        sight: &Sight,
    ) -> std::result::Result<(TitleDeleted, DeleteAsk), Refusal> {
        let (who, see) = (*a, Arc::clone(sight));
        let claimed = self.blocking(move |s| {
            let item = s.visible_ask(&who, id, &see)?.item_id;
            s.may_delete_titles(&who)?;
            let mut busy = s.deciding();
            // Read again: from here on nobody decides or takes it back.
            let ask = s.ask_repo()?.get(id)?;
            if ask.state != DeleteAskState::Open || !busy.insert(id) {
                return Err(Refusal::from(over()));
            }
            let all = s.clone();
            Ok((item, Claim { all, ask: id }))
        });
        let (item, claim) = claimed.await?;
        let done = self
            .delete_claimed(a, item, seen, parts, files, sight, claim)
            .await?;
        let (who, see) = (*a, Arc::clone(sight));
        let ask = self
            .blocking(move |s| s.visible_ask(&who, id, &see))
            .await?;
        Ok((done, ask))
    }

    /// A title, or a part of it, was just deleted: whoever asked for just that has their answer.
    pub(super) fn answer_asks(&self, titles: &[LibraryTitle], by: Id) {
        let Ok(repo) = self.ask_repo() else {
            return;
        };
        let answer = || -> Result<Option<Id>> {
            let ids: Vec<Id> = titles.iter().map(|t| t.id).collect();
            let Some(ask) = repo.open_of(&ids)? else {
                return Ok(None);
            };
            let wanted = ask.seasons();
            let left = self.live_files(titles)?;
            let still = |n: Option<u32>| n.is_none_or(|n| wanted.contains(&n));
            if left
                .iter()
                .any(|f| wanted.is_empty() || still(f.file.season))
            {
                return Ok(None);
            }
            let d = DeleteDecision {
                state: DeleteAskState::Deleted,
                answer: None,
                by,
                at: self.now(),
            };
            Ok(repo.decide(ask.id, &d)?.then_some(ask.id))
        };
        match answer() {
            Ok(Some(id)) => self.tell_ask(id),
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "who asked for a deleted title is not told"),
        }
    }
}
