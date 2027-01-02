//! What a run found or did. Counts only; no hashes, emails or tokens ever land here.

use std::collections::BTreeMap;

use serde::Serialize;

/// Why a person does not get one of their old libraries.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AccessNote {
    pub user: String,
    /// The old library's name.
    pub library: String,
    /// `not_here`: no library here holds it. `holds_more`: `here` also has titles this person did
    /// not see before. `unknown_titles`: nobody can say whether they did. `not_read`: `here` was not
    /// scanned to the end. `same_name`: several old libraries have the name that is all the right
    /// says, so none of them is given. `hidden_folder`: a folder in it was hidden from them, and it
    /// is not known which. `rights_unknown`: some of their rights could not be read, so they get no
    /// library. `hidden_titles`: they have the library, but these titles in it stay hidden from them,
    /// because nobody knows whether they saw them. `existing`: the account was here before the import
    /// (or somebody changed it since) and keeps the rights it has here, without the `limits`.
    pub reason: &'static str,
    pub here: Option<String>,
    /// The right it was about: `watch` or `delete`.
    pub right: &'static str,
    /// Limits the old server had and the account does not have here: `libraries`, `age`, `unrated`,
    /// `tags`, `titles`, `hours`, `delete`, `disabled`, `playback`, `download`, `live_tv`, `remote`,
    /// `devices`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<&'static str>,
    /// How many titles `reason` is about, and up to three of them.
    #[serde(skip_serializing_if = "is_zero")]
    pub count: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub titles: Vec<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct UsersReport {
    pub in_jellyfin: u32,
    pub created: u32,
    /// Same name already exists in the engine: kept as is, only their watch data is merged.
    pub existing: u32,
    pub admins: u32,
    /// Hash copied; checked at the first login, then replaced by Argon2.
    pub password_kept: u32,
    /// No password came along (read over the address, Plex, an old SHA1 hash, none there either): closed
    /// until the person sets one with an invite link.
    pub reset_required: u32,
    /// They go on with their old password: their first sign-in asks the old server, as long as it runs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub old_password: bool,
    /// Who they are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reset_names: Vec<String>,
    /// Who has another name here, because an account of somebody else has theirs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub renamed: Vec<Renamed>,
    /// Users limited to some libraries in Jellyfin.
    pub folder_limited: u32,
    /// Limited users for whom no engine library was found (neither by content nor by name): they see nothing yet.
    pub folder_limited_unresolved: u32,
    /// Limited users with at least one Jellyfin library mapped to engine libraries by where its items live.
    pub folder_mapped_by_content: u32,
    /// Libraries a limited person had and does not get here, with the reason: the admin decides.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub library_access: Vec<AccessNote>,
    /// Accounts of an earlier import whose libraries were worked out anew; nobody had changed them.
    #[serde(skip_serializing_if = "is_zero")]
    pub rights_updated: u32,
    /// Old user ids newly kept as aliases, so apps and Seerr that stored them keep working.
    pub aliases_added: u32,
    pub with_avatar_in_db: u32,
    /// Avatars copied into the engine (a dry run: would be copied). Needs the images folder.
    pub avatars_copied: u32,
    /// Users with an avatar in Jellyfin whose file was not found or not usable in the images folder.
    pub avatars_missing: u32,
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct KindMatch {
    pub total: u32,
    pub by_provider: u32,
    pub by_path: u32,
    pub by_name: u32,
    pub by_structure: u32,
    pub unmatched: u32,
}

impl KindMatch {
    pub fn matched(&self) -> u32 {
        self.by_provider + self.by_path + self.by_name + self.by_structure
    }
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct DataReport {
    /// Non-empty (user, item) states read from Jellyfin.
    pub rows_read: u64,
    pub played: u64,
    pub resume: u64,
    pub favourites: u64,
    /// Rows for items that are matched or parked under a provider key.
    pub rows_usable: u64,
    pub created: u64,
    pub updated: u64,
    pub unchanged: u64,
    /// Not matched yet, stored under a provider key so a later scan finds them.
    pub parked: u64,
    pub dropped: u64,
    /// Rows the reader left out: people not imported, or titles Jellyfin itself no longer has
    /// (its placeholder rows), so the person sees why some old state did not come over.
    pub skipped: u64,
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct ItemChanges {
    pub redirects_added: u32,
    pub redirects_unchanged: u32,
    pub added_at_set: u32,
    pub added_at_unchanged: u32,
    pub provider_ids_added: u32,
    /// An id that differed from the engine's own match: Jellyfin's wins, metadata is refetched.
    pub provider_ids_corrected: u32,
    pub provider_ids_unchanged: u32,
    /// Titles taken over from Jellyfin: an episode the engine could only name "Episode N" or
    /// "TBA", a series the engine could not match online.
    pub titles_set: u32,
    /// Age ratings and tags taken over because they keep somebody from a title.
    #[serde(skip_serializing_if = "is_zero")]
    pub marks_set: u32,
}

/// Collections (box sets). Left out of the JSON while the source has none.
#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct CollectionsReport {
    pub in_source: u32,
    /// Collections created in the engine.
    pub created: u32,
    /// Collections that already exist (same name): only missing members are added.
    pub existing: u32,
    /// Members newly put into a collection.
    pub members_added: u32,
    /// Members the engine has no matching item for yet.
    pub members_unmatched: u32,
    /// Collections with no matched member: not created.
    pub skipped_empty: u32,
    /// Collections that are here with seasons or episodes in them, which a collection does not show yet.
    /// At most 200.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_shown: Vec<NotShown>,
}

/// A collection and how many of its titles are in it without being shown.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NotShown {
    pub name: String,
    pub count: u32,
}

/// Playlists. Left out of the JSON while the source has none.
#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct PlaylistsReport {
    pub in_source: u32,
    pub created: u32,
    /// A playlist of that person and name exists already: left as it is.
    pub existing: u32,
    pub members_added: u32,
    /// Members the engine has no matching item for.
    pub members_unmatched: u32,
    /// No matched member (or no owner): not created.
    pub skipped_empty: u32,
    /// Those of `skipped_empty` that would be named in `unmatched` but may be private: only how many.
    #[serde(skip_serializing_if = "is_zero")]
    pub private_empty: u32,
    /// Those here that others could see on the old server; here only their owner does.
    #[serde(skip_serializing_if = "is_zero")]
    pub shared: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Unmatched {
    pub kind: &'static str,
    pub name: String,
    pub year: Option<i32>,
    pub has_watch_data: bool,
}

/// The old server's video conversion setting and what the import does with it.
#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct TranscodingReport {
    /// The old server's setting was read.
    pub read: bool,
    /// The old server converts video (hardware acceleration set up, or the switch on).
    pub on_in_source: bool,
    /// The hardware acceleration the old server used (`vaapi`, `qsv` ...).
    pub hardware: Option<String>,
    /// A real run switches video conversion on here (a dry run: would). Never switches it off.
    pub turn_on: bool,
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub dry_run: bool,
    /// The films and series of the old server and what they are here, for their pictures. Not
    /// part of the answer.
    #[serde(skip)]
    pub same: Vec<(engine_domain::Id, engine_domain::Id)>,
    pub users: UsersReport,
    pub items: BTreeMap<String, KindMatch>,
    pub data: DataReport,
    pub changes: ItemChanges,
    #[serde(skip_serializing_if = "is_default")]
    pub collections: CollectionsReport,
    #[serde(skip_serializing_if = "playlists_default")]
    pub playlists: PlaylistsReport,
    #[serde(skip_serializing_if = "transcoding_default")]
    pub transcoding: TranscodingReport,
    /// Jellyfin rows of types the engine does not import (music, collections, people), by type.
    pub skipped_types: BTreeMap<String, u64>,
    /// At most 200: first collections and playlists (kinds `collection` and `playlist`) that would be
    /// here without a title, then favourite artists without an entry here (kind `artist`), then series
    /// first, items with watch data first. Private playlists are not in here
    /// (`PlaylistsReport::private_empty`), only in `unmatched_total`.
    pub unmatched: Vec<Unmatched>,
    pub unmatched_total: u32,
    /// Lists the old server ended early (see `SrcDb::short_lists`).
    #[serde(skip_serializing_if = "none")]
    pub short_lists: u32,
    pub notes: Vec<String>,
    /// Films and series that keep what somebody wrote on them by hand.
    #[serde(skip_serializing_if = "none")]
    pub own: u32,
    /// Devices that stay signed in, and keys of other programs that keep working.
    #[serde(skip_serializing_if = "none")]
    pub devices: u32,
    #[serde(skip_serializing_if = "none")]
    pub keys: u32,
    /// This server goes on under the id of the old one, so the apps see the server they know.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub same_server: bool,
}

fn none(n: &u32) -> bool {
    *n == 0
}

fn playlists_default(c: &PlaylistsReport) -> bool {
    *c == PlaylistsReport::default()
}

fn transcoding_default(c: &TranscodingReport) -> bool {
    *c == TranscodingReport::default()
}

fn is_default(c: &CollectionsReport) -> bool {
    *c == CollectionsReport::default()
}

impl Report {
    /// Names a collection or playlist none of whose titles is here, or an artist who has no entry, once.
    pub(crate) fn without_titles(&mut self, kind: &'static str, name: &str) {
        const MOST: usize = 100;
        let lists = |u: &&Unmatched| matches!(u.kind, "collection" | "playlist" | "artist");
        let at = self.unmatched.iter().take_while(lists).count();
        let there = |u: &Unmatched| u.kind == kind && u.name == name;
        if name.is_empty() || self.unmatched[..at].iter().any(there) {
            return;
        }
        self.unmatched_total += 1;
        if at < MOST {
            let name = name.to_owned();
            let list = Unmatched {
                kind,
                name,
                year: None,
                has_watch_data: false,
            };
            self.unmatched.insert(at, list);
            self.unmatched.truncate(200);
        }
    }

    pub fn matched_percent(&self) -> f64 {
        let (m, t) = self
            .items
            .values()
            .fold((0u32, 0u32), |a, k| (a.0 + k.matched(), a.1 + k.total));
        if t == 0 {
            100.0
        } else {
            f64::from(m) * 100.0 / f64::from(t)
        }
    }

    /// True when a real run would write nothing.
    pub fn is_noop(&self) -> bool {
        self.users.created == 0
            && self.users.aliases_added == 0
            && self.data.created == 0
            && self.data.updated == 0
            && self.changes.redirects_added == 0
            && self.changes.added_at_set == 0
            && self.changes.provider_ids_added == 0
            && self.changes.provider_ids_corrected == 0
            && self.changes.titles_set == 0
            && self.changes.marks_set == 0
            && self.users.rights_updated == 0
            && self.collections.created == 0
            && self.collections.members_added == 0
            && self.playlists.created == 0
            && !self.transcoding.turn_on
    }
}
