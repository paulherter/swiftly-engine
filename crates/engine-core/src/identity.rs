//! Fixing a title by hand (administrators): search the provider, re-match, edit fields, pick a
//! picture. The work happens in the provider adapter (`engine_domain::Identifier`) and the
//! metadata store; this module checks who may do it and what is a valid value.

use engine_domain::{
    EngineError, Id, ItemKind, MetaPatch, Provider, RemoteHit, RemoteImage, Result,
};

use crate::{Core, Session};

/// What an administrator may change on a title. `None` = leave as is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemEdit {
    pub title: Option<String>,
    pub sort_title: Option<String>,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub genres: Option<Vec<String>>,
    /// Community rating, 0 to 10.
    pub rating: Option<f64>,
    pub studios: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    /// Official (age) rating such as `FSK 12`; empty clears it.
    pub official_rating: Option<String>,
    /// The whole cast and crew in the order to show them (add, remove, reorder).
    pub people: Option<Vec<EditPerson>>,
    /// The fields that are locked after this edit, plus every field this edit writes. `None`:
    /// every field this edit writes is locked, the rest stays as it was.
    pub locked: Option<Vec<String>>,
    /// Music (D7). Album: the artist it is filed under, by name.
    pub album_artist: Option<String>,
    /// Track: disc, number on it, and the artist of the track (empty = back to the file's tag).
    pub disc: Option<u32>,
    pub number: Option<u32>,
    pub track_artist: Option<String>,
}

/// One cast or crew line of an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPerson {
    pub name: String,
    /// `actor`, `director`, `writer` or `producer`.
    pub kind: String,
    pub role: Option<String>,
}

/// What the edit sheet shows beyond the item row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditDetails {
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub tags: Vec<String>,
    pub people: Vec<EditPerson>,
    pub locked: Vec<String>,
}

const MAX_PEOPLE: usize = 300;
const MAX_NAME: usize = 200;
const PERSON_KINDS: [&str; 5] = ["actor", "guest", "director", "writer", "producer"];

const MAX_TITLE: usize = 300;
const MAX_OVERVIEW: usize = 20_000;
pub(crate) const MAX_GENRES: usize = 40;
pub(crate) const MAX_GENRE: usize = 100;

fn clean_list(field: &str, list: &[String], max: usize, each: usize) -> Result<Vec<String>> {
    if list.len() > max {
        return Err(EngineError::invalid(field, format!("at most {max}")));
    }
    let mut out: Vec<String> = Vec::new();
    for x in list {
        let x = clean(field, x, each, false)?;
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&x)) {
            out.push(x);
        }
    }
    Ok(out)
}

pub(crate) fn clean(field: &str, v: &str, max: usize, may_be_empty: bool) -> Result<String> {
    let t = v.trim();
    if t.is_empty() && !may_be_empty {
        return Err(EngineError::invalid(field, "must not be empty"));
    }
    if t.chars().count() > max {
        return Err(EngineError::invalid(
            field,
            format!("at most {max} characters"),
        ));
    }
    if t.chars().any(|c| c.is_control() && c != '\n') {
        return Err(EngineError::invalid(field, "no control characters"));
    }
    Ok(t.to_owned())
}

impl Core {
    /// What an edit sheet shows: the genres and the hand-locked fields (administrators only; an
    /// empty answer for everybody else).
    pub fn edit_state(&self, s: &Session, id: Id) -> Result<(Vec<String>, Vec<String>)> {
        let row = self.visible_row(s, id)?;
        let genres = match &self.inner.meta {
            Some(m) => m.values(id, "genre")?,
            None => Vec::new(),
        };
        let locked = if Self::collection_admin(s).is_ok() {
            row.locked_fields
        } else {
            Vec::new()
        };
        Ok((genres, locked))
    }

    /// Everything the edit sheet lists (administrators only).
    pub fn edit_details(&self, s: &Session, id: Id) -> Result<EditDetails> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        let Some(m) = &self.inner.meta else {
            return Ok(EditDetails {
                locked: row.locked_fields,
                ..Default::default()
            });
        };
        Ok(EditDetails {
            genres: m.values(id, "genre")?,
            studios: m.values(id, "studio")?,
            tags: m.values(id, "tag")?,
            people: m
                .people(id)?
                .into_iter()
                .map(|p| EditPerson {
                    name: p.name,
                    kind: p.kind,
                    role: p.role,
                })
                .collect(),
            locked: row.locked_fields,
        })
    }

    /// Reads one title again: its files are scanned again by the caller (the folders come
    /// back), its metadata is fetched again on the next worker pass and, with `replace_images`,
    /// its provider and local pictures are dropped first so new ones are chosen. Fields locked by
    /// hand, pictures chosen by hand and the match fixed by hand stay. Series, seasons, albums
    /// and artists take their children along. Administrators only.
    pub fn refresh_item(
        &self,
        s: &Session,
        id: Id,
        replace_images: bool,
    ) -> Result<Vec<std::path::PathBuf>> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        let mut ids = vec![id];
        let mut folders: Vec<std::path::PathBuf> = Vec::new();
        let mut unreadable: Vec<Id> = Vec::new();
        let mut add_folders = |r: &engine_domain::ItemRow| {
            for f in r.files.iter().filter(|f| f.missing_since.is_none()) {
                if f.unreadable_since.is_some() {
                    unreadable.push(f.id);
                }
                if let Ok(Some(d)) = self.r().dirs.get(f.dir_id)
                    && !folders.contains(&d.path)
                    && folders.len() < 200
                {
                    folders.push(d.path);
                }
            }
        };
        add_folders(&row);
        if row.kind.is_container() {
            let mut start = 0;
            loop {
                let q = engine_domain::ItemQuery {
                    parent: Some(id),
                    recursive: true,
                    start,
                    limit: engine_domain::ItemQuery::MAX_LIMIT,
                    ..Default::default()
                };
                let page = self.r().items.query(&q)?;
                let n = page.items.len();
                for r in &page.items {
                    ids.push(r.id);
                    add_folders(r);
                }
                if n < engine_domain::ItemQuery::MAX_LIMIT as usize || ids.len() > 20_000 {
                    break;
                }
                start += engine_domain::ItemQuery::MAX_LIMIT;
            }
        }
        // A file marked unreadable is skipped by every scan until it changes on disk.
        if !unreadable.is_empty() {
            self.r().files.retry_unreadable(&unreadable)?;
        }
        if replace_images {
            for i in &ids {
                for img in self.r().images.list(engine_domain::ImageOwner::Item, *i)? {
                    if matches!(img.source.as_str(), "tmdb" | "local") {
                        self.r().images.delete_one(
                            engine_domain::ImageOwner::Item,
                            *i,
                            &img.kind,
                            img.idx,
                        )?;
                    }
                }
            }
        }
        if let Some(m) = &self.inner.meta {
            m.mark_meta_stale(&ids)?;
        }
        // The backoff and the "no match" memory would hold the refresh back.
        for i in &ids {
            let _ = self.r().settings.remove(&engine_domain::meta_state_key(i));
        }
        Ok(folders)
    }

    /// A visible movie or series, for an administrator.
    fn identity_row(&self, s: &Session, id: Id) -> Result<engine_domain::ItemRow> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        if matches!(row.kind, ItemKind::Movie | ItemKind::Series) {
            Ok(row)
        } else {
            Err(EngineError::invalid(
                "id",
                "only movies and series can be matched",
            ))
        }
    }

    /// `Ok` when this user may fix this title, album or artist by hand.
    pub fn can_identify(&self, s: &Session, id: Id) -> Result<()> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        if matches!(row.kind, ItemKind::Album | ItemKind::Artist) {
            return Ok(());
        }
        self.identity_row(s, id).map(|_| ())
    }

    fn music_identifier(&self) -> Result<&dyn engine_domain::music_requests::MusicIdentifier> {
        self.inner.music_identifier.as_deref().ok_or_else(|| {
            EngineError::invalid("provider", "no music metadata provider is configured")
        })
    }

    /// Albums for a title (and artist name) at MusicBrainz. Administrators only.
    pub fn music_search_albums(
        &self,
        s: &Session,
        title: &str,
        artist: Option<&str>,
    ) -> Result<Vec<engine_domain::music_requests::MusicAlbumHit>> {
        Self::collection_admin(s)?;
        self.music_identifier()?.search_albums(title, artist)
    }

    /// Artists for a name at MusicBrainz. Administrators only.
    pub fn music_search_artists(
        &self,
        s: &Session,
        name: &str,
    ) -> Result<Vec<engine_domain::music_requests::MusicArtistHit>> {
        Self::collection_admin(s)?;
        self.music_identifier()?.search_artists(name)
    }

    /// Pins a MusicBrainz match on an album (`Some` ids) or artist (`artist`). Administrators
    /// only; the item must be an album for album ids and an artist for an artist id.
    pub fn music_identify_apply(
        &self,
        s: &Session,
        id: Id,
        release_group: Option<&str>,
        release: Option<&str>,
        artist: Option<&str>,
    ) -> Result<()> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        let ok_id = |v: &str| v.len() == 36 && v.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        for v in [release_group, release, artist].into_iter().flatten() {
            if !ok_id(v) {
                return Err(EngineError::invalid("id", "a MusicBrainz id"));
            }
        }
        let m = self.music_identifier()?;
        match row.kind {
            ItemKind::Album if release_group.is_some() || release.is_some() => {
                m.apply_album(id, release_group, release)
            }
            ItemKind::Artist if artist.is_some() => m.apply_artist(id, artist.unwrap_or_default()),
            _ => Err(EngineError::invalid(
                "id",
                "the id does not fit this kind of item",
            )),
        }
    }

    /// Candidates for a wrong match. Name and year default to the item's own.
    pub fn identify_search(
        &self,
        s: &Session,
        id: Id,
        name: Option<&str>,
        year: Option<i32>,
    ) -> Result<Vec<RemoteHit>> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        if matches!(row.kind, ItemKind::Album | ItemKind::Artist) {
            return self.identify_search_music(&row, name);
        }
        let row = self.identity_row(s, id)?;
        // Without a TMDB key an empty list would read as "nothing found": say why instead.
        if self.inner.identifier.is_none() {
            return Err(EngineError::Conflict {
                code: METADATA_OFF,
                message: "Filmdaten sind aus: Ohne TMDB-Schlüssel kann Swiftly hier nicht suchen."
                    .into(),
            });
        }
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => clean("name", n, 200, false)?,
            None => row.title.clone(),
        };
        let year = year.or(row.year.filter(|_| name == row.title));
        let kind = if row.kind == ItemKind::Series {
            "series"
        } else {
            "movie"
        };
        self.remote_search(kind, &name, year)
    }

    fn identify_search_music(
        &self,
        row: &engine_domain::ItemRow,
        name: Option<&str>,
    ) -> Result<Vec<RemoteHit>> {
        let Some(m) = self.inner.music_identifier.as_deref() else {
            return Err(EngineError::Conflict {
                code: METADATA_OFF,
                message: "Musikdaten sind aus: Die Suche über MusicBrainz ist auf diesem Server abgeschaltet."
                    .into(),
            });
        };
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&row.title);
        if row.kind == ItemKind::Artist {
            return Ok(m
                .search_artists(name)?
                .into_iter()
                .map(|h| RemoteHit {
                    provider: Provider::MusicBrainzArtist,
                    external_id: h.mbid,
                    title: h.name,
                    year: None,
                    overview: h.disambiguation,
                    kind: None,
                })
                .collect());
        }
        let artist = row
            .parent_id
            .and_then(|p| self.r().items.by_id(p).ok().flatten())
            .filter(|a| a.kind == ItemKind::Artist)
            .map(|a| a.title);
        let mut hits = m.search_albums(name, artist.as_deref())?;
        // Album, EP, Single, then the rest; inside a type MusicBrainz's own score order stays
        // (the sort is stable).
        hits.sort_by_key(|h| release_rank(h.primary_type.as_deref()));
        Ok(hits
            .into_iter()
            .map(|h| RemoteHit {
                provider: Provider::MusicBrainzReleaseGroup,
                external_id: h.mbid,
                title: h.title,
                year: h.year,
                overview: h.artist,
                kind: Some(release_kind(h.primary_type.as_deref()).to_owned()),
            })
            .collect())
    }

    /// Re-matches the item to a provider id; metadata and pictures follow, the match is locked.
    /// An album or artist takes a MusicBrainz id.
    pub fn identify_apply(
        &self,
        s: &Session,
        id: Id,
        provider: Provider,
        external_id: &str,
    ) -> Result<()> {
        Self::collection_admin(s)?;
        let kind = self.visible_row(s, id)?.kind;
        if kind == ItemKind::Album {
            return self.music_identify_apply(s, id, Some(external_id.trim()), None, None);
        }
        if kind == ItemKind::Artist {
            return self.music_identify_apply(s, id, None, None, Some(external_id.trim()));
        }
        self.identity_row(s, id)?;
        let ext = external_id.trim();
        if ext.is_empty() || ext.len() > 12 || !ext.bytes().all(|b| b.is_ascii_digit()) {
            return Err(EngineError::invalid("id", "a number"));
        }
        self.identify(id, provider, ext)
    }

    /// The pictures the provider offers for the matched item (`kind`: `primary`, `backdrop`,
    /// `logo`; empty = all).
    pub fn remote_images_of(&self, s: &Session, id: Id, kind: &str) -> Result<Vec<RemoteImage>> {
        self.identity_row(s, id)?;
        match &self.inner.identifier {
            Some(i) => i.remote_images(id, kind),
            None => Ok(Vec::new()),
        }
    }

    /// Makes one of those pictures the item's own, locked against refreshes.
    pub fn set_item_image(&self, s: &Session, id: Id, kind: &str, url: &str) -> Result<()> {
        self.identity_row(s, id)?;
        match &self.inner.identifier {
            Some(i) => i.set_remote_image(id, kind, url),
            None => Err(EngineError::invalid(
                "provider",
                "no metadata provider is configured",
            )),
        }
    }

    /// Edits fields by hand and locks them against refreshes. `only_changed`: fields equal to the
    /// stored value are skipped (and so not locked), for clients that send the whole record.
    /// Returns the fields written.
    pub fn edit_item(
        &self,
        s: &Session,
        id: Id,
        edit: ItemEdit,
        only_changed: bool,
    ) -> Result<Vec<String>> {
        Self::collection_admin(s)?;
        let row = self.visible_row(s, id)?;
        let Some(meta) = &self.inner.meta else {
            return Err(EngineError::NotFound);
        };
        let (patch, music) = self.plan_edit(&row, &edit, only_changed)?;
        let music_named = music_written(&music);
        let mut written = Vec::new();
        let named = engine_domain::patch_fields(&patch);
        if !named.is_empty() {
            written = meta.edit_meta(id, patch, row.locked_fields.clone(), self.now())?;
        }
        if !music_named.is_empty() || music.track_artist.as_deref() == Some("") {
            let mut w = meta.edit_music(id, music)?;
            written.append(&mut w);
        }
        let named: Vec<String> = named.into_iter().chain(music_named).collect();
        if let Some(want) = &edit.locked {
            let mut set: Vec<String> = Vec::new();
            for f in want {
                if !engine_domain::meta::field::ALL.contains(&f.as_str()) {
                    return Err(EngineError::invalid("lockedFields", "not a field name"));
                }
                if !set.contains(f) {
                    set.push(f.clone());
                }
            }
            // A field this edit writes stays locked, whatever the list says.
            for n in named {
                if !set.contains(&n) {
                    set.push(n);
                }
            }
            let now_locked = self
                .r()
                .items
                .by_id(id)?
                .map(|r| r.locked_fields)
                .unwrap_or_default();
            let same = now_locked.len() == set.len() && set.iter().all(|f| now_locked.contains(f));
            if !same {
                meta.set_locked_fields(id, set)?;
                written.push("locked_fields".to_owned());
            }
        }
        if !written.is_empty() {
            self.save_nfo_after_edit(id);
        }
        Ok(written)
    }
}

impl Core {
    /// Checks every field of an edit and says what it would write; writes nothing, so a bad field
    /// in one item of a batch stops the whole batch before the first write.
    fn plan_edit(
        &self,
        row: &engine_domain::ItemRow,
        edit: &ItemEdit,
        only_changed: bool,
    ) -> Result<(MetaPatch, engine_domain::MusicFieldEdit)> {
        let id = row.id;
        let Some(meta) = &self.inner.meta else {
            return Err(EngineError::NotFound);
        };
        // Checked first, so a bad music field writes nothing.
        let music = self.music_fields(row, edit, only_changed)?;
        let mut patch = MetaPatch::default();
        if let Some(t) = &edit.title {
            let t = clean("title", t, MAX_TITLE, false)?;
            patch.title = Some(t).filter(|t| !only_changed || *t != row.title);
        }
        if let Some(t) = &edit.sort_title {
            let t = clean("sortTitle", t, MAX_TITLE, false)?;
            patch.sort_title = Some(t).filter(|t| !only_changed || *t != row.sort_title);
        }
        if let Some(y) = edit.year {
            if !(1800..=2200).contains(&y) {
                return Err(EngineError::invalid("year", "between 1800 and 2200"));
            }
            patch.year = Some(y).filter(|y| !only_changed || Some(*y) != row.year);
        }
        if let Some(o) = &edit.overview {
            let o = clean("overview", o, MAX_OVERVIEW, true)?;
            patch.overview =
                Some(o).filter(|o| !only_changed || Some(o.as_str()) != row.overview.as_deref());
        }
        if let Some(r) = edit.rating {
            if !(0.0..=10.0).contains(&r) || r.is_nan() {
                return Err(EngineError::invalid("rating", "between 0 and 10"));
            }
            let r = (r * 10.0).round() / 10.0;
            patch.community_rating =
                Some(r).filter(|r| !only_changed || Some(*r) != row.community_rating);
        }
        if let Some(g) = &edit.genres {
            let out = clean_list("genres", g, MAX_GENRES, MAX_GENRE)?;
            let same = only_changed && meta.values(id, "genre")? == out;
            patch.genres = (!same).then_some(out);
        }
        if let Some(r) = &edit.official_rating {
            let r = clean("officialRating", r, 32, true)?;
            patch.official_rating = Some(r)
                .filter(|r| !only_changed || Some(r.as_str()) != row.official_rating.as_deref());
        }
        if let Some(g) = &edit.studios {
            let out = clean_list("studios", g, MAX_GENRES, MAX_NAME)?;
            let same = only_changed && meta.values(id, "studio")? == out;
            patch.studios = (!same).then_some(out);
        }
        if let Some(g) = &edit.tags {
            let out = clean_list("tags", g, MAX_GENRES, MAX_GENRE)?;
            let same = only_changed && meta.values(id, "tag")? == out;
            patch.tags = (!same).then_some(out);
        }
        if let Some(list) = &edit.people {
            if list.len() > MAX_PEOPLE {
                return Err(EngineError::invalid("people", "at most 300"));
            }
            let stored = meta.people(id)?;
            let mut out: Vec<engine_domain::PersonCredit> = Vec::new();
            for p in list {
                let name = clean("people", &p.name, MAX_NAME, false)?;
                let kind = p.kind.trim().to_ascii_lowercase();
                if !PERSON_KINDS.contains(&kind.as_str()) {
                    return Err(EngineError::invalid(
                        "people",
                        "kind is actor, guest, director, writer or producer",
                    ));
                }
                let role = match &p.role {
                    Some(r) => Some(clean("people", r, MAX_NAME, true)?).filter(|r| !r.is_empty()),
                    None => None,
                };
                // Somebody who is already on the title keeps the provider id, so the portrait stays.
                let known = stored.iter().find(|s| s.name == name);
                out.push(engine_domain::PersonCredit {
                    name,
                    kind,
                    role,
                    tmdb_id: known.and_then(|k| k.tmdb_id),
                    profile: None,
                });
            }
            let same = only_changed
                && stored.len() == out.len()
                && stored
                    .iter()
                    .zip(&out)
                    .all(|(a, b)| a.name == b.name && a.kind == b.kind && a.role == b.role);
            patch.people = (!same).then_some(out);
        }
        if let Some(want) = &edit.locked {
            for f in want {
                if !engine_domain::meta::field::ALL.contains(&f.as_str()) {
                    return Err(EngineError::invalid("lockedFields", "not a field name"));
                }
            }
        }
        Ok((patch, music))
    }

    /// Edits an album and some of its tracks in ONE transaction: every field is checked first and
    /// a failure writes nothing. `tracks` are tracks of this album. Returns the fields written to
    /// the album.
    pub fn edit_album_with_tracks(
        &self,
        s: &Session,
        id: Id,
        edit: ItemEdit,
        tracks: Vec<(Id, ItemEdit)>,
    ) -> Result<Vec<String>> {
        Self::collection_admin(s)?;
        let Some(meta) = &self.inner.meta else {
            return Err(EngineError::NotFound);
        };
        let album = self.visible_row(s, id)?;
        if album.kind != ItemKind::Album {
            return Err(EngineError::invalid("tracks", "only an album has tracks"));
        }
        if tracks.len() > 1000 {
            return Err(EngineError::invalid("tracks", "at most 1000"));
        }
        let mut rows = vec![(album, edit)];
        for (tid, e) in tracks {
            let row = self.visible_row(s, tid)?;
            if row.kind != ItemKind::Track || row.parent_id != Some(id) {
                return Err(EngineError::invalid("tracks", "not a track of this album"));
            }
            if rows.iter().any(|(r, _)| r.id == tid) {
                return Err(EngineError::invalid("tracks", "a track twice"));
            }
            rows.push((row, e));
        }
        let mut steps = Vec::with_capacity(rows.len());
        for (row, e) in &rows {
            let (patch, music) = self.plan_edit(row, e, false)?;
            let named: Vec<String> = engine_domain::patch_fields(&patch)
                .into_iter()
                .chain(music_written(&music))
                .collect();
            steps.push(engine_domain::MusicEditStep {
                item: row.id,
                patch,
                music,
                named,
                locked: e.locked.clone(),
            });
        }
        let out = meta.edit_music_batch(steps, self.now())?;
        for ((row, _), w) in rows.iter().zip(&out) {
            if !w.is_empty() {
                self.save_nfo_after_edit(row.id);
            }
        }
        Ok(out.into_iter().next().unwrap_or_default())
    }
}

/// What a batch edit does to one list field of every chosen episode: names are added or taken
/// away, the rest of each episode's list stays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListChange {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// The shared change of an episode batch edit (J7).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeBatchEdit {
    pub genres: Option<ListChange>,
    pub studios: Option<ListChange>,
    pub tags: Option<ListChange>,
    pub official_rating: Option<String>,
    pub rating: Option<f64>,
    /// Fields to lock on every chosen episode (the locks they have stay).
    pub lock: Vec<String>,
    /// Fields to open again on every chosen episode.
    pub unlock: Vec<String>,
}

impl ListChange {
    fn apply(&self, field: &str, now: &[String]) -> Result<Vec<String>> {
        let add = clean_list(field, &self.add, MAX_GENRES, MAX_NAME)?;
        let mut out: Vec<String> = now
            .iter()
            .filter(|n| !self.remove.iter().any(|r| r.trim().eq_ignore_ascii_case(n)))
            .cloned()
            .collect();
        for a in add {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(&a)) {
                out.push(a);
            }
        }
        if out.len() > MAX_GENRES {
            return Err(EngineError::invalid(field, format!("at most {MAX_GENRES}")));
        }
        Ok(out)
    }
}

impl Core {
    /// Changes shared fields of several episodes of a season or series in ONE transaction (all or
    /// nothing). Every id must be an episode below `parent`. Returns, per episode in order, the
    /// fields written. Uses the same checks and locks as a single edit.
    pub fn edit_episodes(
        &self,
        s: &Session,
        parent: Id,
        ids: Vec<Id>,
        edit: EpisodeBatchEdit,
    ) -> Result<Vec<Vec<String>>> {
        Self::collection_admin(s)?;
        let Some(meta) = &self.inner.meta else {
            return Err(EngineError::NotFound);
        };
        let top = self.visible_row(s, parent)?;
        if !matches!(top.kind, ItemKind::Season | ItemKind::Series) {
            return Err(EngineError::invalid("id", "a season or a series"));
        }
        if ids.is_empty() || ids.len() > 1000 {
            return Err(EngineError::invalid("ids", "1 to 1000 episodes"));
        }
        for f in edit.lock.iter().chain(&edit.unlock) {
            if !engine_domain::meta::field::ALL.contains(&f.as_str()) {
                return Err(EngineError::invalid("lockFields", "not a field name"));
            }
        }
        let mut steps = Vec::with_capacity(ids.len());
        let mut seen: Vec<Id> = Vec::new();
        for eid in ids {
            if seen.contains(&eid) {
                return Err(EngineError::invalid("ids", "an episode twice"));
            }
            seen.push(eid);
            let row = self.visible_row(s, eid)?;
            let below = row.kind == ItemKind::Episode
                && match row.parent_id {
                    Some(p) if p == parent => true,
                    Some(p) if top.kind == ItemKind::Series => {
                        self.visible_row(s, p)?.parent_id == Some(parent)
                    }
                    _ => false,
                };
            if !below {
                return Err(EngineError::invalid("ids", "not an episode of this title"));
            }
            let list =
                |c: &Option<ListChange>, f: &str, kind: &str| -> Result<Option<Vec<String>>> {
                    match c {
                        Some(c) => Ok(Some(c.apply(f, &meta.values(eid, kind)?)?)),
                        None => Ok(None),
                    }
                };
            let one = ItemEdit {
                genres: list(&edit.genres, "genres", "genre")?,
                studios: list(&edit.studios, "studios", "studio")?,
                tags: list(&edit.tags, "tags", "tag")?,
                official_rating: edit.official_rating.clone(),
                rating: edit.rating,
                ..ItemEdit::default()
            };
            let (patch, music) = self.plan_edit(&row, &one, true)?;
            let named = engine_domain::patch_fields(&patch);
            let locked = if edit.lock.is_empty() && edit.unlock.is_empty() {
                None
            } else {
                let mut set: Vec<String> = row
                    .locked_fields
                    .iter()
                    .filter(|f| !edit.unlock.contains(f) || named.contains(f))
                    .cloned()
                    .collect();
                for f in &edit.lock {
                    if !set.contains(f) {
                        set.push(f.clone());
                    }
                }
                Some(set)
            };
            steps.push(engine_domain::MusicEditStep {
                item: eid,
                patch,
                music,
                named,
                locked,
            });
        }
        let ids = seen;
        let mut out = meta.edit_music_batch(steps, self.now())?;
        // Added by name, also where a plugin had put it already.
        let added = edit.tags.as_ref().map_or(&[][..], |t| &t.add);
        for (id, w) in ids.iter().zip(&mut out) {
            if !added.is_empty() && meta.claim_tags(*id, added)? && !w.iter().any(|f| f == "tags") {
                w.push("tags".to_owned());
            }
        }
        for (id, w) in ids.iter().zip(&out) {
            if !w.is_empty() {
                self.save_nfo_after_edit(*id);
            }
        }
        Ok(out)
    }
}

/// The fields a [`MusicFieldEdit`] locks.
fn music_written(m: &engine_domain::MusicFieldEdit) -> Vec<String> {
    use engine_domain::meta::field;
    let mut v = Vec::new();
    if m.album_artist.is_some() {
        v.push(field::ALBUM_ARTIST.to_owned());
    }
    if m.disc.is_some() {
        v.push(field::DISC.to_owned());
    }
    if m.number.is_some() {
        v.push(field::TRACK_NUMBER.to_owned());
    }
    if m.track_artist.as_deref().is_some_and(|a| !a.is_empty()) {
        v.push(field::TRACK_ARTIST.to_owned());
    }
    v
}

impl Core {
    /// The music part of an edit, checked against the kind of the item. A field that does not
    /// belong to the kind is an error, or with `only_changed` (a client that sends the whole
    /// item) left out; so is a value that is the stored one.
    fn music_fields(
        &self,
        row: &engine_domain::ItemRow,
        e: &ItemEdit,
        only_changed: bool,
    ) -> Result<engine_domain::MusicFieldEdit> {
        let mut m = engine_domain::MusicFieldEdit::default();
        let wrong = |what: &str, ok: bool| -> Result<bool> {
            if ok {
                Ok(true)
            } else if only_changed {
                Ok(false)
            } else {
                Err(EngineError::invalid(what, "does not belong to this item"))
            }
        };
        if let Some(a) = &e.album_artist
            && wrong("albumArtist", row.kind == ItemKind::Album)?
        {
            let a = clean("albumArtist", a, MAX_NAME, false)?;
            let current = match row.parent_id {
                Some(p) => self.r().items.by_id(p)?.map(|r| r.title),
                None => None,
            };
            if !(only_changed && current.as_deref() == Some(a.as_str())) {
                m.album_artist = Some(a);
            }
        }
        let numbers = row.numbers.unwrap_or_default();
        if let Some(d) = e.disc
            && wrong("disc", row.kind == ItemKind::Track)?
        {
            if !(1..=99).contains(&d) {
                return Err(EngineError::invalid("disc", "between 1 and 99"));
            }
            if !(only_changed && numbers.season == Some(d)) {
                m.disc = Some(d);
            }
        }
        if let Some(n) = e.number
            && wrong("trackNumber", row.kind == ItemKind::Track)?
        {
            if n > 9999 {
                return Err(EngineError::invalid("trackNumber", "at most 9999"));
            }
            if !(only_changed && numbers.episode == Some(n)) {
                m.number = Some(n);
            }
        }
        if let Some(a) = &e.track_artist
            && wrong("trackArtist", row.kind == ItemKind::Track)?
        {
            let a = clean("trackArtist", a, MAX_NAME, true)?;
            let album_artist = match row.parent_id {
                Some(p) => match self.r().items.by_id(p)? {
                    Some(al) => match al.parent_id {
                        Some(ar) => self.r().items.by_id(ar)?.map(|r| (r.id, r.title)),
                        None => None,
                    },
                    None => None,
                },
                None => None,
            };
            let current = match self.inner.meta.as_ref() {
                Some(meta) => meta.track_artist_override(row.id)?,
                None => None,
            }
            .or_else(|| self.track_artist_of(row, album_artist.as_ref()))
            .or_else(|| album_artist.map(|(_, n)| n));
            if !(only_changed
                && (a.is_empty()
                    || current
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(&a))))
            {
                m.track_artist = Some(a);
            }
        }
        Ok(m)
    }
}

/// The error code of a search that cannot run because the provider is switched off.
const METADATA_OFF: &str = "metadata_off";

/// The release type of a MusicBrainz release group as the web labels it.
fn release_kind(primary: Option<&str>) -> &'static str {
    match primary.map(str::to_ascii_lowercase).as_deref() {
        Some("album") => "album",
        Some("ep") => "ep",
        Some("single") => "single",
        _ => "other",
    }
}

/// Sort position of a release type: Album, EP, Single, everything else.
fn release_rank(primary: Option<&str>) -> u8 {
    match release_kind(primary) {
        "album" => 0,
        "ep" => 1,
        "single" => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod release_order_tests {
    use super::*;

    #[test]
    fn album_comes_before_ep_before_single_before_the_rest() {
        let mut v = vec![
            Some("Other"),
            None,
            Some("Single"),
            Some("EP"),
            Some("Album"),
            Some("Broadcast"),
        ];
        v.sort_by_key(|t| release_rank(*t));
        assert_eq!(
            v,
            vec![
                Some("Album"),
                Some("EP"),
                Some("Single"),
                Some("Other"),
                None,
                Some("Broadcast")
            ]
        );
        assert_eq!(release_kind(Some("ep")), "ep");
        assert_eq!(release_kind(None), "other");
    }
}
