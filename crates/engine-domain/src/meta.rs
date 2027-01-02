//! Metadata write side (additive, M3). `engine-meta` fills items through `MetaRepo`;
//! `engine-db` implements it. Fields named in `item.locked_fields` are never written.

use crate::enums::Provider;
use crate::error::{EngineError, Result};
use swiftly_proto::Id;

/// Field names as they appear in `item.locked_fields`.
pub mod field {
    pub const TITLE: &str = "title";
    pub const SORT_TITLE: &str = "sort_title";
    pub const ORIGINAL_TITLE: &str = "original_title";
    pub const OVERVIEW: &str = "overview";
    pub const TAGLINE: &str = "tagline";
    pub const YEAR: &str = "year";
    pub const PREMIERE: &str = "premiere_at";
    pub const RUNTIME: &str = "runtime_ms";
    pub const OFFICIAL_RATING: &str = "official_rating";
    pub const COMMUNITY_RATING: &str = "community_rating";
    pub const CRITIC_RATING: &str = "critic_rating";
    pub const GENRES: &str = "genres";
    pub const STUDIOS: &str = "studios";
    pub const PEOPLE: &str = "people";
    pub const TAGS: &str = "tags";
    /// Music: the artist an album is filed under (an album's parent).
    pub const ALBUM_ARTIST: &str = "album_artist";
    /// Music: the artist of one track (what the file tag said before the edit).
    pub const TRACK_ARTIST: &str = "track_artist";
    /// Music: the track number and the disc of a track.
    pub const TRACK_NUMBER: &str = "track_number";
    pub const DISC: &str = "disc";

    /// Every name a hand edit may lock.
    pub const ALL: [&str; 19] = [
        TITLE,
        SORT_TITLE,
        ORIGINAL_TITLE,
        OVERVIEW,
        TAGLINE,
        YEAR,
        PREMIERE,
        RUNTIME,
        OFFICIAL_RATING,
        COMMUNITY_RATING,
        CRITIC_RATING,
        GENRES,
        STUDIOS,
        PEOPLE,
        TAGS,
        ALBUM_ARTIST,
        TRACK_ARTIST,
        TRACK_NUMBER,
        DISC,
    ];
}

/// The settings key of an item's metadata backoff and "no match" memory.
pub fn meta_state_key(item: &Id) -> String {
    format!("meta:state:{item}")
}

/// A cast or crew entry. `kind`: `actor`, `director`, `writer`, `producer`, `artist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonCredit {
    pub name: String,
    pub kind: String,
    pub role: Option<String>,
    pub tmdb_id: Option<i64>,
    /// Remote portrait file name at the provider (stored as text, fetched by the images job only).
    pub profile: Option<String>,
}

/// A stored credit with its person id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonView {
    pub person_id: Id,
    pub name: String,
    pub kind: String,
    pub role: Option<String>,
    pub tmdb_id: Option<i64>,
}

/// A collection (box set) an item belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionRef {
    pub tmdb_id: String,
    pub name: String,
}

/// A trailer on the net: a YouTube video, only linked to, never fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetTrailer {
    /// The YouTube video key (see [`NetTrailer::new`]).
    pub key: String,
    pub name: String,
    /// ISO 639-1, when the source names one.
    pub language: Option<String>,
}

/// As in the item detail (`remoteTrailers`): the link instead of the key.
impl serde::Serialize for NetTrailer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("url", &self.url())?;
        if !self.name.is_empty() {
            m.serialize_entry("name", &self.name)?;
        }
        if let Some(l) = &self.language {
            m.serialize_entry("language", l)?;
        }
        m.end()
    }
}

impl NetTrailer {
    /// The `kind` of its stored values ([`MetaRepo::values`]).
    pub const VALUE_KIND: &'static str = "trailer";

    /// `None` for a key that is no YouTube video key: it ends up in a link.
    pub fn new(key: &str, name: &str, language: Option<&str>) -> Option<Self> {
        let ok = (6..=20).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        let line = |s: &str, max: usize| -> String {
            s.chars()
                .filter(|c| !c.is_control())
                .take(max)
                .collect::<String>()
                .trim()
                .to_owned()
        };
        ok.then(|| NetTrailer {
            key: key.to_owned(),
            name: line(name, 200),
            language: language.map(|l| line(l, 8)).filter(|l| !l.is_empty()),
        })
    }

    pub fn url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.key)
    }

    /// The stored form: key, language and name, split by tabs (none of them holds one).
    pub fn to_value(&self) -> String {
        format!(
            "{}\t{}\t{}",
            self.key,
            self.language.as_deref().unwrap_or(""),
            self.name
        )
    }

    pub fn from_value(v: &str) -> Option<Self> {
        let mut p = v.splitn(3, '\t');
        let (key, language) = (p.next()?, p.next()?);
        Self::new(key, p.next().unwrap_or(""), Some(language))
    }
}

/// Whether a series still runs, in Jellyfin's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesStatus {
    Continuing,
    Ended,
    Unreleased,
}

impl SeriesStatus {
    /// The `kind` of its stored value ([`MetaRepo::values`]).
    pub const VALUE_KIND: &'static str = "status";

    pub fn as_str(self) -> &'static str {
        match self {
            SeriesStatus::Continuing => "Continuing",
            SeriesStatus::Ended => "Ended",
            SeriesStatus::Unreleased => "Unreleased",
        }
    }

    /// The words of TMDB, NFO files and Jellyfin's own; `None` for any other (a series that is
    /// only planned has no state in Jellyfin either).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "continuing" | "returning series" | "returning" | "pilot" => Some(Self::Continuing),
            "ended" | "canceled" | "cancelled" => Some(Self::Ended),
            "unreleased" => Some(Self::Unreleased),
            _ => None,
        }
    }
}

/// What a source found. `None` = the source knows nothing: the stored value stays.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetaPatch {
    pub title: Option<String>,
    /// The title the item sorts under (hand edit; a provider never sets it).
    pub sort_title: Option<String>,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub year: Option<i32>,
    pub premiere_at: Option<i64>,
    pub runtime_ms: Option<i64>,
    pub official_rating: Option<String>,
    pub community_rating: Option<f64>,
    pub critic_rating: Option<i32>,
    pub genres: Option<Vec<String>>,
    pub studios: Option<Vec<String>>,
    pub people: Option<Vec<PersonCredit>>,
    /// Free tags (hand edit; they also drive the parental tag rules). A provider never sets them.
    pub tags: Option<Vec<String>>,
    pub provider_ids: Vec<(Provider, String)>,
    pub collection: Option<CollectionRef>,
    /// Where a special (season 0 episode) airs: (before season, before episode, after season).
    /// `None`: the source says nothing, the stored placement stays.
    pub airs: Option<(Option<u32>, Option<u32>, Option<u32>)>,
    /// Trailers on the net, best first. An empty list removes the stored ones.
    pub trailers: Option<Vec<NetTrailer>>,
    /// Whether a series still runs.
    pub series_status: Option<SeriesStatus>,
}

/// A person as stored (cast and crew pages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonRow {
    pub id: Id,
    pub name: String,
    pub overview: Option<String>,
    pub birth_date: Option<i64>,
    /// TMDB's number of the person; a person read from an NFO file has none.
    pub tmdb_id: Option<i64>,
}

/// The music fields a hand edit sets beyond the item row. `None` = leave as is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MusicFieldEdit {
    /// Album: the name of the artist it is filed under (an existing artist of the library, or a
    /// new one).
    pub album_artist: Option<String>,
    /// Track: the disc and the number on it.
    pub disc: Option<u32>,
    pub number: Option<u32>,
    /// Track: the artist of the track; empty = back to what the file says.
    pub track_artist: Option<String>,
}

/// One item of an album save: what to write and which fields stay locked afterwards.
#[derive(Debug, Clone, Default)]
pub struct MusicEditStep {
    pub item: Id,
    pub patch: MetaPatch,
    pub music: MusicFieldEdit,
    /// The fields this step writes (patch and music), always locked.
    pub named: Vec<String>,
    /// The lock list the caller asked for (already checked); `None` leaves the others as they are.
    pub locked: Option<Vec<String>>,
}

/// Kind of the values that say which tags of an item its NFO file brought ([`MetaRepo::file_tags`]).
pub const FILE_TAG: &str = "file_tag";

/// What the first look at the NFO file of a title brought ([`MetaRepo::first_read`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirstRead {
    /// `None` = there is no file to take them from.
    pub tags: Option<Vec<String>>,
    /// Only used while the title has none.
    pub rating: Option<String>,
    /// A look-up of the rating on the net follows.
    pub rating_to_come: bool,
    /// Why the file could not be read (short, English): the title stays unread.
    pub failed: Option<String>,
}

/// A title that stays unread because something went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub title: String,
    pub why: String,
}

/// Writes metadata and reads the parts `ItemRow` does not carry.
pub trait MetaRepo: Send + Sync {
    /// Applies every step in ONE transaction (an album and its tracks): all or nothing. Returns
    /// the fields written per step. Default: the store has no music.
    fn edit_music_batch(&self, _steps: Vec<MusicEditStep>, _now: i64) -> Result<Vec<Vec<String>>> {
        Err(EngineError::NotFound)
    }
    /// Writes the music fields of a hand edit in one transaction and locks exactly those fields
    /// (`album_artist`, `disc`, `track_number`, `track_artist`), so a rescan keeps them. Returns
    /// the fields written. Default: the store has no music.
    fn edit_music(&self, _item: Id, _edit: MusicFieldEdit) -> Result<Vec<String>> {
        Err(EngineError::NotFound)
    }
    /// The hand-set artist of a track, if any.
    fn track_artist_override(&self, _item: Id) -> Result<Option<String>> {
        Ok(None)
    }
    /// Applies the patch in one transaction, skipping locked fields, and sets `metadata_at = now`.
    /// Returns the names of the fields written. Idempotent: the same patch twice changes nothing.
    fn apply_meta(&self, item: Id, patch: MetaPatch, now: i64) -> Result<Vec<String>>;
    /// Values of an item: `genre`, `studio`, `tag`, `trailer` or `status`, in stored order.
    fn values(&self, item: Id, kind: &str) -> Result<Vec<String>>;
    /// [`MetaRepo::values`] for many items in one read; items without values are left out.
    fn values_many(
        &self,
        items: &[Id],
        kind: &str,
    ) -> Result<std::collections::HashMap<Id, Vec<String>>> {
        let mut out = std::collections::HashMap::new();
        for id in items {
            let v = self.values(*id, kind)?;
            if !v.is_empty() {
                out.insert(*id, v);
            }
        }
        Ok(out)
    }
    /// The genres of the tracks of these albums, the most common first; albums whose tracks have
    /// none are left out.
    fn album_track_genres(
        &self,
        _albums: &[Id],
    ) -> Result<std::collections::HashMap<Id, Vec<String>>> {
        Ok(std::collections::HashMap::new())
    }
    /// Adds or takes back a tag of a plugin. Nothing is locked: what a file or a service says about
    /// the title still comes in, beside it. Only a tag a plugin added can be taken back. Returns
    /// whether something changed. Default: the store has no plugins.
    fn plugin_tag(&self, _item: Id, _tag: &str, _on: bool) -> Result<bool> {
        Err(EngineError::NotFound)
    }
    /// The tags the NFO file of an item has now: they stand beside those from elsewhere, and one that
    /// left the file goes again. Nothing happens when the tags are locked. Returns whether something
    /// changed. Default: none are kept.
    fn file_tags(&self, _item: Id, _tags: &[String]) -> Result<bool> {
        Ok(false)
    }
    /// Titles whose NFO file was not read yet, films and series first: those nobody tried, or with
    /// `failed` those that could not be read. Default: none.
    fn unread(&self, _failed: bool, _limit: u32) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// Nobody tried to read the NFO file of one of these titles, or of what it lies in.
    fn any_unread(&self, _items: &[Id]) -> Result<bool> {
        Ok(false)
    }
    /// What these NFO files say; from then on the rules of a person decide about the title.
    /// Returns those that got their rating from it.
    fn first_read(&self, _reads: Vec<(Id, FirstRead)>) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// The look-up of the rating came to an end (`None`), or why it did not.
    fn rating_read(&self, _item: Id, _failed: Option<&str>) -> Result<()> {
        Ok(())
    }
    /// How many titles something went wrong with, and the first few of them.
    fn unread_problems(&self, _limit: u32) -> Result<(u64, Vec<Unread>)> {
        Ok((0, Vec::new()))
    }
    /// Somebody added these tags by hand: from now on they are not a plugin's. Returns whether one
    /// was. Default: the store has no plugins.
    fn claim_tags(&self, _item: Id, _tags: &[String]) -> Result<bool> {
        Ok(false)
    }
    fn people(&self, item: Id) -> Result<Vec<PersonView>>;
    /// Items whose metadata was never filled (`metadata_at` is NULL) or is older than `before`,
    /// the never filled ones first and of them the newest (a series before what lies in it), then
    /// oldest first. `kinds` as `item.kind` texts (e.g. `movie`).
    fn pending_meta(&self, kinds: &[&str], before: i64, limit: u32) -> Result<Vec<Id>>;
    /// Films and series without a poster whose metadata was never fetched (or before `before`), in
    /// the order people see them: what they are watching, the newest of each library, the first
    /// ones of each library by name, then the rest, newest first. Default: none.
    fn without_poster(&self, _before: i64, _limit: u32) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// Replaces the locked fields (the user edits and locks).
    fn set_locked_fields(&self, item: Id, fields: Vec<String>) -> Result<()>;
    /// Marks these items as never filled (`metadata_at` empty), so the metadata worker reads
    /// them again soon. Locked fields stay locked. Default: nothing.
    fn mark_meta_stale(&self, _items: &[Id]) -> Result<()> {
        Ok(())
    }
    /// A hand edit: writes every field the patch names (even a locked one) and locks exactly
    /// those fields, so no later automatic refresh changes them. Returns the fields written.
    /// The default composes the three steps; a store overrides it with one transaction.
    fn edit_meta(
        &self,
        item: Id,
        patch: MetaPatch,
        locked_now: Vec<String>,
        now: i64,
    ) -> Result<Vec<String>> {
        let named = patch_fields(&patch);
        let open: Vec<String> = locked_now
            .iter()
            .filter(|l| !named.contains(l))
            .cloned()
            .collect();
        self.set_locked_fields(item, open)?;
        let written = self.apply_meta(item, patch, now)?;
        let mut all = locked_now;
        for n in named {
            if !all.contains(&n) {
                all.push(n);
            }
        }
        self.set_locked_fields(item, all)?;
        Ok(written)
    }
    /// One person, or `None`.
    fn person(&self, _id: Id) -> Result<Option<PersonRow>> {
        Ok(None)
    }
    /// Ids of the titles a person is credited on, in the order of the credits. For a season or an
    /// episode it is the series.
    fn person_items(&self, _person: Id) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// People by name (case-insensitive substring of `term`, all when empty), A to Z, from
    /// `start`, at most `limit`. Only people with at least one credit.
    fn persons(&self, _term: &str, _start: u32, _limit: u32) -> Result<Vec<PersonRow>> {
        Ok(Vec::new())
    }
    /// The names of the people with a credit that a search may mean, unsorted; whether somebody
    /// may see one of their titles is for the caller to ask.
    fn names_like(
        &self,
        scope: &crate::search_text::TitleScope,
    ) -> Result<Vec<crate::search_text::PersonName>> {
        use crate::search_text::{PersonName, TitleScope};
        let terms = match scope {
            TitleScope::Words(w) => w.clone(),
            TitleScope::Start(s) => vec![s.clone()],
            TitleScope::All => vec![String::new()],
        };
        let mut out: Vec<PersonName> = Vec::new();
        for t in &terms {
            for p in self.persons(t, 0, 1000)? {
                if !out.iter().any(|o| o.id == p.id) {
                    out.push(PersonName {
                        id: p.id,
                        name: p.name,
                        tmdb_id: p.tmdb_id,
                    });
                }
            }
        }
        Ok(out)
    }
    /// One person by exact name (case-insensitive), or `None`.
    fn person_by_name(&self, _name: &str) -> Result<Option<PersonRow>> {
        Ok(None)
    }
    /// Ids of the items in a collection (box set), in collection order.
    fn collection_members(&self, _collection: Id) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// The collections (box sets) an item is a member of: `(id, title)`, A to Z.
    fn collections_of(&self, _item: Id) -> Result<Vec<(Id, String)>> {
        Ok(Vec::new())
    }
    /// Makes a user collection (`source = 'user'`) in `library`; `owner` is who made it. Members
    /// are added by [`MetaRepo::add_collection_items`].
    fn create_collection(
        &self,
        _library: Id,
        _name: &str,
        _owner: Option<Id>,
        _now: i64,
    ) -> Result<Id> {
        Err(EngineError::NotFound)
    }
    /// Renames a collection. `NotFound` when `id` is no collection.
    fn rename_collection(&self, _id: Id, _name: &str, _now: i64) -> Result<()> {
        Err(EngineError::NotFound)
    }
    /// Appends items to a collection (already-present ones are skipped); returns how many were new.
    fn add_collection_items(&self, _id: Id, _items: &[Id], _now: i64) -> Result<u32> {
        Err(EngineError::NotFound)
    }
    /// Takes items out of a collection; returns how many were members.
    fn remove_collection_items(&self, _id: Id, _items: &[Id], _now: i64) -> Result<u32> {
        Err(EngineError::NotFound)
    }
    /// Deletes a collection (its members stay). `NotFound` when `id` is no collection.
    fn delete_collection(&self, _id: Id) -> Result<()> {
        Err(EngineError::NotFound)
    }
}

/// The `locked_fields` names of the fields a patch sets.
pub fn patch_fields(p: &MetaPatch) -> Vec<String> {
    let mut v = Vec::new();
    let mut add = |on: bool, n: &str| {
        if on {
            v.push(n.to_owned());
        }
    };
    add(p.title.is_some(), field::TITLE);
    add(p.sort_title.is_some(), field::SORT_TITLE);
    add(p.original_title.is_some(), field::ORIGINAL_TITLE);
    add(p.overview.is_some(), field::OVERVIEW);
    add(p.tagline.is_some(), field::TAGLINE);
    add(p.year.is_some(), field::YEAR);
    add(p.premiere_at.is_some(), field::PREMIERE);
    add(p.runtime_ms.is_some(), field::RUNTIME);
    add(p.official_rating.is_some(), field::OFFICIAL_RATING);
    add(p.community_rating.is_some(), field::COMMUNITY_RATING);
    add(p.critic_rating.is_some(), field::CRITIC_RATING);
    add(p.genres.is_some(), field::GENRES);
    add(p.studios.is_some(), field::STUDIOS);
    add(p.people.is_some(), field::PEOPLE);
    add(p.tags.is_some(), field::TAGS);
    v
}

/// One search result of an online provider (Identify).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteHit {
    pub provider: Provider,
    pub external_id: String,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    /// Release type of a MusicBrainz album: `album`, `ep`, `single` or `other`. `None` elsewhere.
    pub kind: Option<String>,
}

/// Search and identify by hand (`/Items/RemoteSearch/*`, `/Items/{id}/Identify`). Blocking: call it
/// from a blocking worker. `None` in `Core` means no provider is configured.
/// One picture a provider offers for an item (`kind`: `primary`, `backdrop`, `logo`).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteImage {
    pub kind: String,
    /// The full picture; `set_remote_image` takes exactly this text back.
    pub url: String,
    pub thumb_url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub language: Option<String>,
    pub rating: Option<f64>,
    pub votes: Option<u32>,
}

pub trait Identifier: Send + Sync {
    /// `kind`: `movie` or `series`.
    fn search(&self, kind: &str, name: &str, year: Option<i32>) -> Result<Vec<RemoteHit>>;
    /// Fixes the match of an item to a provider id and refreshes its metadata.
    fn identify(&self, item: Id, provider: Provider, external_id: &str) -> Result<()>;
    /// The pictures the provider has for the matched item, best first. `kind` as in [`RemoteImage`].
    fn remote_images(&self, _item: Id, _kind: &str) -> Result<Vec<RemoteImage>> {
        Ok(Vec::new())
    }
    /// Makes one of those pictures the item's picture of `kind` and keeps it through refreshes.
    /// `url` must be one `remote_images` returned.
    fn set_remote_image(&self, _item: Id, _kind: &str, _url: &str) -> Result<()> {
        Err(EngineError::invalid(
            "provider",
            "no metadata provider is configured",
        ))
    }
}

/// One genre spelling folded to its key: lower case, `-`/`_`/`.` as spaces, `and` as `&`.
fn genre_key(g: &str) -> String {
    let lowered: String = g
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if matches!(c, '-' | '_' | '.') { ' ' } else { c })
        .collect();
    lowered
        .split_whitespace()
        .map(|w| if w == "and" { "&" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One genre as a concept: its name per language and the spellings that mean it.
struct Concept {
    en: &'static str,
    de: &'static str,
    spellings: &'static [&'static str],
}

const CONCEPTS: &[Concept] = &[
    Concept {
        en: "Science Fiction",
        de: "Science Fiction",
        spellings: &["Sci-Fi", "SciFi", "Sci Fi", "SF", "Science-Fiction"],
    },
    Concept {
        en: "Fantasy",
        de: "Fantasy",
        spellings: &[],
    },
    Concept {
        en: "Action",
        de: "Action",
        spellings: &[],
    },
    Concept {
        en: "Adventure",
        de: "Abenteuer",
        spellings: &[],
    },
    Concept {
        en: "War",
        de: "Krieg",
        spellings: &["Kriegsfilm"],
    },
    Concept {
        en: "Politics",
        de: "Politik",
        spellings: &[],
    },
    Concept {
        en: "Comedy",
        de: "Komödie",
        spellings: &["Komodie"],
    },
    Concept {
        en: "Crime",
        de: "Krimi",
        spellings: &["Kriminalfilm"],
    },
    Concept {
        en: "Romance",
        de: "Liebesfilm",
        spellings: &["Liebe"],
    },
    Concept {
        en: "Documentary",
        de: "Dokumentarfilm",
        spellings: &["Dokumentation"],
    },
    Concept {
        en: "Family",
        de: "Familie",
        spellings: &[],
    },
    Concept {
        en: "Music",
        de: "Musik",
        spellings: &[],
    },
    Concept {
        en: "History",
        de: "Historie",
        spellings: &["Geschichte"],
    },
];

/// Combined names (TMDB TV) and the concepts they stand for, by index into [`CONCEPTS`].
const COMBINED: &[(&[&str], &[usize])] = &[
    (
        &[
            "Sci-Fi & Fantasy",
            "Sci-Fi and Fantasy",
            "Science Fiction & Fantasy",
        ],
        &[0, 1],
    ),
    (
        &[
            "Action & Adventure",
            "Action and Adventure",
            "Action & Abenteuer",
        ],
        &[2, 3],
    ),
    (
        &["War & Politics", "War and Politics", "Krieg & Politik"],
        &[4, 5],
    ),
];

impl Concept {
    fn matches(&self, key: &str) -> bool {
        [self.en, self.de]
            .iter()
            .chain(self.spellings)
            .any(|n| genre_key(n) == key)
    }

    fn name(&self, de: bool) -> &'static str {
        if de { self.de } else { self.en }
    }
}

/// The genre names a spelling stands for, as concept indices (empty = unknown spelling).
fn concepts_of(key: &str) -> Vec<usize> {
    if let Some((_, c)) = COMBINED
        .iter()
        .find(|(from, _)| from.iter().any(|f| genre_key(f) == key))
    {
        return c.to_vec();
    }
    CONCEPTS
        .iter()
        .position(|c| c.matches(key))
        .into_iter()
        .collect()
}

/// The genres of one item with variants merged, named in the metadata language `lang` ("de",
/// "de-DE" give German names, anything else English) and duplicates dropped (case-insensitive,
/// order kept). Jellyfin's genre items are one per case-insensitive name; the concept table is
/// ours so TMDB/NFO variants and the two languages fall together too. Unknown names stay as
/// they are.
pub fn canonical_genres(genres: &[String], lang: &str) -> Vec<String> {
    let de = lang.trim().to_lowercase().starts_with("de");
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for g in genres {
        let key = genre_key(g);
        if key.is_empty() {
            continue;
        }
        let known = concepts_of(&key);
        let names: Vec<String> = if known.is_empty() {
            vec![g.trim().to_owned()]
        } else {
            known
                .iter()
                .map(|i| CONCEPTS[*i].name(de).to_owned())
                .collect()
        };
        for n in names {
            if seen.insert(genre_key(&n)) {
                out.push(n);
            }
        }
    }
    out
}

/// Every stored spelling that folds into a genre set containing `name`, for a genre filter
/// (the match in SQL is case-insensitive). Independent of the language.
pub fn genre_spellings(name: &str) -> Vec<String> {
    let mut out = vec![name.trim().to_owned()];
    let key = genre_key(name);
    if let [one] = concepts_of(&key).as_slice() {
        let c = &CONCEPTS[*one];
        out.extend([c.en, c.de].iter().map(|s| (*s).to_owned()));
        out.extend(c.spellings.iter().map(|s| (*s).to_owned()));
        for (from, to) in COMBINED {
            if to.contains(one) {
                out.extend(from.iter().map(|f| (*f).to_owned()));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod genre_tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn variants_merge_and_case_duplicates_drop_in_english() {
        assert_eq!(
            canonical_genres(
                &v(&[
                    "Drama",
                    "Sci-Fi",
                    "science fiction",
                    "Sci-Fi & Fantasy",
                    "drama"
                ]),
                "en"
            ),
            ["Drama", "Science Fiction", "Fantasy"]
        );
        assert_eq!(
            canonical_genres(
                &v(&["Action and Adventure", "Abenteuer", "Action"]),
                "en-US"
            ),
            ["Action", "Adventure"]
        );
        assert_eq!(
            canonical_genres(&v(&["Krimi", " ", "krimi"]), "en"),
            ["Crime"]
        );
    }

    #[test]
    fn the_nas_list_in_german_has_no_english_names_and_no_duplicates() {
        let nas = v(&[
            "Abenteuer",
            "Action",
            "Action & Adventure",
            "Animation",
            "Dokumentarfilm",
            "Drama",
            "Familie",
            "Fantasy",
            "Horror",
            "Komödie",
            "Krimi",
            "Liebesfilm",
            "Musik",
            "Mystery",
            "Sci-Fi & Fantasy",
            "Science Fiction",
            "Talk",
            "Thriller",
        ]);
        let got = canonical_genres(&nas, "de-DE");
        let mut want = v(&[
            "Abenteuer",
            "Action",
            "Animation",
            "Dokumentarfilm",
            "Drama",
            "Familie",
            "Fantasy",
            "Horror",
            "Komödie",
            "Krimi",
            "Liebesfilm",
            "Musik",
            "Mystery",
            "Science Fiction",
            "Talk",
            "Thriller",
        ]);
        let mut sorted = got.clone();
        sorted.sort();
        want.sort();
        assert_eq!(sorted, want, "{got:?}");
        assert_eq!(
            canonical_genres(
                &v(&["War & Politics", "Krieg & Politik", "Adventure"]),
                "de"
            ),
            ["Krieg", "Politik", "Abenteuer"]
        );
    }

    #[test]
    fn a_filter_name_reaches_every_stored_spelling() {
        let s = genre_spellings("Science Fiction");
        for x in ["Sci-Fi", "Sci-Fi & Fantasy", "Science Fiction"] {
            assert!(s.iter().any(|y| y == x), "{x} in {s:?}");
        }
        assert!(genre_spellings("Fantasy").contains(&"Sci-Fi & Fantasy".to_owned()));
        let a = genre_spellings("Abenteuer");
        assert!(
            a.contains(&"Adventure".to_owned()) && a.contains(&"Action & Adventure".to_owned())
        );
        assert_eq!(genre_spellings("Mystery"), ["Mystery"]);
    }
}
