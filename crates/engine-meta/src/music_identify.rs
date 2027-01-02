//! Identify for library albums and artists (an administrator fixes a wrong match by hand).
//!
//! MusicBrainz is searched with the shared client (one request a second, the engine's
//! User-Agent, fixed host). A chosen id is looked up first, so a wrong id costs the item
//! nothing, and is then pinned like a film match by hand: the id rows get confidence 1.0 (a
//! rescan and the name lookup job never replace them) and the title and year are written as
//! hand edits (locked fields, a rescan keeps them). The front cover comes from the cover
//! archive through the cover proxy and is stored as a chosen picture (source `user`), which a
//! refresh keeps.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::music_requests::{CoverImage, CoverSource, MusicAlbumHit, MusicArtistHit};
use engine_domain::{
    EngineError, Id, ImageOwner, ImageRow, ItemKind, ItemQuery, MetaPatch, Provider, ProviderRef,
    Result,
};
use swiftly_net::HttpTransport;

use crate::job::MetaEnv;
use crate::musicbrainz::{MbError, MusicBrainzClient};

const SEARCH_LIMIT: u32 = 10;

fn mb_error(e: MbError) -> EngineError {
    match e {
        MbError::RateLimited(after) => EngineError::Busy {
            retry_after: Duration::from_secs(after.unwrap_or(5).clamp(1, 120)),
        },
        MbError::NotFound => EngineError::invalid("id", "MusicBrainz does not know this id"),
        _ => EngineError::External {
            provider: "musicbrainz".into(),
        },
    }
}

/// A person typing and trying spellings asks the same text again and again: the answer of a
/// search is reused this long, so a retry costs MusicBrainz nothing.
const SEARCH_TTL: Duration = Duration::from_secs(5 * 60);
const SEARCH_CACHE_MAX: usize = 64;
/// A 429 or 503 with a wait up to this long is waited out once, quietly, before the person sees
/// a "too many tries".
const RETRY_UP_TO: u64 = 3;

enum Answer {
    Albums(Vec<MusicAlbumHit>),
    Artists(Vec<MusicArtistHit>),
}

pub struct MusicIdentity<T> {
    env: MetaEnv,
    client: MusicBrainzClient<T>,
    covers: Option<Arc<dyn CoverSource>>,
    cache: Mutex<HashMap<String, (Instant, Arc<Answer>)>>,
    /// Covers that are gone from the cache, for [`Self::restore_covers`].
    lost: crate::LostPictures,
    /// Albums without a cover, for [`Self::fill_covers`].
    bare: Mutex<Bare>,
}

/// So often the library is looked through for albums without a cover.
const LOOK_EVERY_MS: i64 = 10 * 60 * 1000;
/// An album the archive has no cover of is asked for again after this.
const ASK_AGAIN_MS: i64 = 7 * 24 * 3600 * 1000;
/// Came from the archive by itself: a picture next to the music or one chosen by hand replaces it.
const ARCHIVE: &str = "archive";

#[derive(Default)]
struct Bare {
    queue: VecDeque<(Id, String)>,
    looked_at: Option<i64>,
    /// No cover at the last look. Only the second one counts: a scan may still be reading the files.
    before: HashSet<Id>,
    asked: HashMap<Id, i64>,
}

/// Runs a MusicBrainz call; when it is throttled with a short wait, waits and asks once more.
/// The client's own queue (one request a second) is untouched: the second try goes through it.
async fn retried<R, F, Fut>(mut call: F) -> std::result::Result<R, MbError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<R, MbError>>,
{
    match call().await {
        Err(MbError::RateLimited(after)) if after.unwrap_or(2) <= RETRY_UP_TO => {
            tokio::time::sleep(Duration::from_secs(after.unwrap_or(2).max(1))).await;
            call().await
        }
        other => other,
    }
}

impl<T: HttpTransport> MusicIdentity<T> {
    pub fn new(
        env: MetaEnv,
        client: MusicBrainzClient<T>,
        covers: Option<Arc<dyn CoverSource>>,
    ) -> Self {
        MusicIdentity {
            lost: crate::LostPictures::new(env.cache_dir.join("music-identify")),
            env,
            client,
            covers,
            cache: Mutex::new(HashMap::new()),
            bare: Mutex::default(),
        }
    }

    fn cached(&self, key: &str) -> Option<Arc<Answer>> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.get(key)
            .filter(|(at, _)| at.elapsed() < SEARCH_TTL)
            .map(|(_, a)| Arc::clone(a))
    }

    fn remember(&self, key: String, a: Answer) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() >= SEARCH_CACHE_MAX {
            c.retain(|_, (at, _)| at.elapsed() < SEARCH_TTL);
            if c.len() >= SEARCH_CACHE_MAX {
                c.clear();
            }
        }
        c.insert(key, (Instant::now(), Arc::new(a)));
    }

    fn now(&self) -> i64 {
        (self.env.clock)()
    }

    pub async fn search_albums(
        &self,
        title: &str,
        artist: Option<&str>,
    ) -> Result<Vec<MusicAlbumHit>> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(EngineError::invalid("name", "1 to 200 characters"));
        }
        let key = format!(
            "album\u{1}{}\u{1}{}",
            title.to_lowercase(),
            artist.unwrap_or("").trim().to_lowercase()
        );
        if let Some(a) = self.cached(&key)
            && let Answer::Albums(h) = &*a
        {
            return Ok(h.clone());
        }
        let mut hits = retried(|| self.client.search_albums_by(title, artist, SEARCH_LIMIT))
            .await
            .map_err(mb_error)?;
        // A known artist that finds nothing: the title alone may still be right.
        if hits.is_empty() && artist.is_some() {
            hits = retried(|| self.client.search_albums_by(title, None, SEARCH_LIMIT))
                .await
                .map_err(mb_error)?;
        }
        self.remember(key, Answer::Albums(hits.clone()));
        Ok(hits)
    }

    pub async fn search_artists(&self, name: &str) -> Result<Vec<MusicArtistHit>> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err(EngineError::invalid("name", "1 to 200 characters"));
        }
        let key = format!("artist\u{1}{}", name.to_lowercase());
        if let Some(a) = self.cached(&key)
            && let Answer::Artists(h) = &*a
        {
            return Ok(h.clone());
        }
        let hits = retried(|| self.client.search_artists(name, SEARCH_LIMIT))
            .await
            .map_err(mb_error)?;
        self.remember(key, Answer::Artists(hits.clone()));
        Ok(hits)
    }

    fn row(&self, item: Id, kind: ItemKind) -> Result<engine_domain::ItemRow> {
        let row = self.env.items.by_id(item)?.ok_or(EngineError::NotFound)?;
        if row.kind != kind {
            return Err(EngineError::invalid(
                "id",
                "not an album or artist to match",
            ));
        }
        Ok(row)
    }

    pub(crate) fn pin(&self, item: Id, provider: Provider, id: &str) -> Result<()> {
        self.env.refs.set(ProviderRef {
            item_id: item,
            provider,
            external_id: id.to_owned(),
            confidence: Some(1.0),
            fetched_at: self.now(),
        })
    }

    pub async fn apply_album(
        &self,
        item: Id,
        release_group: Option<&str>,
        release: Option<&str>,
    ) -> Result<()> {
        let row = self.row(item, ItemKind::Album)?;
        let group = match (release_group, release) {
            (Some(g), _) => g.to_owned(),
            (None, Some(r)) => self
                .client
                .release_group_of(r)
                .await
                .map_err(mb_error)?
                .ok_or_else(|| EngineError::invalid("id", "MusicBrainz does not know this id"))?,
            (None, None) => return Err(EngineError::invalid("id", "an album id is required")),
        };
        let album = self
            .client
            .lookup_release_group(&group)
            .await
            .map_err(mb_error)?
            .ok_or_else(|| EngineError::invalid("id", "MusicBrainz does not know this id"))?;
        self.pin(item, Provider::MusicBrainzReleaseGroup, &album.mbid)?;
        // The release the caller named stays; else the group's usual one.
        let release = release
            .map(str::to_ascii_lowercase)
            .filter(|r| crate::musicbrainz::is_uuid(r))
            .or(album.release.clone());
        if let Some(r) = release {
            self.pin(item, Provider::MusicBrainzAlbum, &r)?;
        }
        if let Some(a) = &album.artist_mbid {
            self.pin(item, Provider::MusicBrainzAlbumArtist, a)?;
        }
        let patch = MetaPatch {
            title: Some(album.title.clone()),
            year: album.year,
            ..MetaPatch::default()
        };
        self.env
            .meta
            .edit_meta(item, patch, row.locked_fields.clone(), self.now())?;
        if let Some(c) = &self.covers {
            match c.cover(true, album.mbid.clone(), 500).await {
                Ok(Some(img)) => {
                    if let Err(e) = self.put_cover(item, &album.mbid, &img, "user") {
                        tracing::warn!(error = %e, "identified album: cover not stored");
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "identified album: cover not fetched"),
            }
        }
        Ok(())
    }

    pub async fn apply_artist(&self, item: Id, artist: &str) -> Result<()> {
        let row = self.row(item, ItemKind::Artist)?;
        let a = self
            .client
            .lookup_artist(artist)
            .await
            .map_err(mb_error)?
            .ok_or_else(|| EngineError::invalid("id", "MusicBrainz does not know this id"))?;
        self.pin(item, Provider::MusicBrainzArtist, &a.mbid)?;
        let patch = MetaPatch {
            title: Some(a.name),
            ..MetaPatch::default()
        };
        self.env
            .meta
            .edit_meta(item, patch, row.locked_fields.clone(), self.now())?;
        Ok(())
    }

    /// Fetches up to `limit` covers of identified albums whose file is gone while their row is
    /// there. Returns how many came back.
    pub async fn restore_covers(&self, limit: u32) -> Result<u32> {
        let Some(covers) = &self.covers else {
            return Ok(0);
        };
        let mut back = 0;
        for _ in 0..limit {
            let Some(row) = self.lost.next(self.env.images.as_ref(), self.now())? else {
                break;
            };
            // `<item>-<release group>.<ext>`
            let group = std::path::Path::new(&row.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix(&format!("{}-", row.owner_id)))
                .map(str::to_owned);
            let Some(group) = group else { continue };
            match covers.cover(true, group.clone(), 500).await {
                Ok(Some(img)) => match self.put_cover(row.owner_id, &group, &img, &row.source) {
                    Ok(()) => back += 1,
                    Err(e) => tracing::warn!(error = %e, "lost album cover not stored"),
                },
                Ok(None) => {}
                Err(_) => {
                    self.lost.retry_later(row, self.now());
                    break;
                }
            }
        }
        Ok(back)
    }

    /// Fetches the covers of up to `limit` library albums that have none, by their release group.
    /// A picture that is there stays, whoever brought it. Returns how many were found.
    pub async fn fill_covers(&self, limit: u32) -> Result<u32> {
        let Some(covers) = &self.covers else {
            return Ok(0);
        };
        self.look_for_bare()?;
        let mut found = 0;
        for _ in 0..limit {
            let Some((item, group)) = self.bare().queue.pop_front() else {
                break;
            };
            match covers.cover(true, group.clone(), 500).await {
                // Somebody may have been faster.
                Ok(Some(img)) if self.without_cover(&[item])?.contains(&item) => {
                    match self.put_cover(item, &group, &img, ARCHIVE) {
                        Ok(()) => found += 1,
                        Err(e) => tracing::warn!(error = %e, "album cover not stored"),
                    }
                }
                Ok(_) => {}
                // The archive is away: the next look finds the album again.
                Err(_) => {
                    self.bare().queue.clear();
                    break;
                }
            }
            let now = self.now();
            self.bare().asked.insert(item, now);
        }
        Ok(found)
    }

    fn bare(&self) -> std::sync::MutexGuard<'_, Bare> {
        self.bare.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn look_for_bare(&self) -> Result<()> {
        let now = self.now();
        {
            let mut b = self.bare();
            let lately = |at: i64| (0..LOOK_EVERY_MS).contains(&(now - at));
            if !b.queue.is_empty() || b.looked_at.is_some_and(lately) {
                return Ok(());
            }
            b.looked_at = Some(now);
            b.asked
                .retain(|_, at| (0..ASK_AGAIN_MS).contains(&(now - *at)));
        }
        let (mut bare, mut queue, mut start) = (HashSet::new(), VecDeque::new(), 0);
        loop {
            let page = self.env.items.query(&ItemQuery {
                kinds: vec![ItemKind::Album],
                hide_missing: true,
                start,
                limit: 200,
                ..ItemQuery::default()
            })?;
            let n = page.items.len() as u32;
            let with_group: Vec<(Id, String)> = page
                .items
                .iter()
                .filter_map(|row| {
                    let mut ids = row.provider_ids.iter();
                    let (_, group) = ids.find(|(p, _)| *p == Provider::MusicBrainzReleaseGroup)?;
                    Some((row.id, group.to_ascii_lowercase()))
                })
                .filter(|(_, group)| crate::musicbrainz::is_uuid(group))
                .collect();
            let ids: Vec<Id> = with_group.iter().map(|a| a.0).collect();
            let none = self.without_cover(&ids)?;
            let b = self.bare();
            for (id, group) in with_group {
                if none.contains(&id) {
                    bare.insert(id);
                    if b.before.contains(&id) && !b.asked.contains_key(&id) {
                        queue.push_back((id, group));
                    }
                }
            }
            drop(b);
            if n < 200 {
                break;
            }
            start += n;
        }
        let mut b = self.bare();
        (b.before, b.queue) = (bare, queue);
        Ok(())
    }

    /// Those of the albums that show no cover, neither one of their own nor one of their songs.
    fn without_cover(&self, albums: &[Id]) -> Result<HashSet<Id>> {
        let cover = |i: &ImageRow| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster");
        let own = self.env.images.list_many(ImageOwner::Item, albums)?;
        let none: Vec<Id> = albums
            .iter()
            .filter(|a| !own.get(a).is_some_and(|all| all.iter().any(cover)))
            .copied()
            .collect();
        let roots: Vec<(Id, ItemKind)> = none.iter().map(|a| (*a, ItemKind::Album)).collect();
        let songs = self.env.images.borrowed_covers(&roots)?.unwrap_or_default();
        Ok(none
            .into_iter()
            .filter(|a| songs.get(a).is_none_or(Vec::is_empty))
            .collect())
    }

    /// The cover as the album's own picture (source `user`: refreshes keep it).
    fn put_cover(&self, item: Id, group: &str, img: &CoverImage, source: &str) -> Result<()> {
        let ext = match img.content_type {
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "jpg",
        };
        let dir: PathBuf = self.env.cache_dir.join("music-identify");
        std::fs::create_dir_all(&dir).map_err(|_| EngineError::External {
            provider: "disk".into(),
        })?;
        let path = dir.join(format!("{item}-{group}.{ext}"));
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &img.bytes)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|_| EngineError::External {
                provider: "disk".into(),
            })?;
        let d = engine_images::describe(&path).map_err(|e| EngineError::Invalid {
            field: "image".into(),
            message: e.to_string(),
        });
        let d = match d {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        self.env.images.set(ImageRow {
            id: Id::from_bytes(
                *blake3::hash(format!("{item}primary0").as_bytes())
                    .as_bytes()
                    .first_chunk::<16>()
                    .unwrap_or(&[0; 16]),
            ),
            owner: ImageOwner::Item,
            owner_id: item,
            kind: "primary".to_owned(),
            idx: 0,
            source: source.to_owned(),
            path: path.to_string_lossy().into_owned(),
            width: Some(d.width),
            height: Some(d.height),
            blurhash: Some(d.blurhash),
            dominant_rgb: Some(d.dominant_rgb),
            tag: blake3::hash(&img.bytes).to_hex().chars().take(16).collect(),
            fetched_at: self.now(),
        })
    }
}

/// Blocking adapter for `engine_domain::music_requests::MusicIdentifier` (called from
/// `spawn_blocking` workers).
pub struct BlockingMusicIdentifier<T> {
    pub inner: Arc<MusicIdentity<T>>,
    pub handle: tokio::runtime::Handle,
}

impl<T: HttpTransport + 'static> engine_domain::music_requests::MusicIdentifier
    for BlockingMusicIdentifier<T>
{
    fn search_albums(&self, title: &str, artist: Option<&str>) -> Result<Vec<MusicAlbumHit>> {
        self.handle
            .block_on(self.inner.search_albums(title, artist))
    }

    fn search_artists(&self, name: &str) -> Result<Vec<MusicArtistHit>> {
        self.handle.block_on(self.inner.search_artists(name))
    }

    fn apply_album(
        &self,
        item: Id,
        release_group: Option<&str>,
        release: Option<&str>,
    ) -> Result<()> {
        self.handle
            .block_on(self.inner.apply_album(item, release_group, release))
    }

    fn apply_artist(&self, item: Id, artist: &str) -> Result<()> {
        self.handle.block_on(self.inner.apply_artist(item, artist))
    }
}
