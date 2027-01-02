//! Delta-sync contract (ARCHITECTURE.md 2.7a, "Vertragsergänzung M0b") and the one visibility
//! rule `Policy::can_see`. Pure: no I/O.

use crate::enums::ItemKind;
use crate::error::Result;
use crate::model::{ItemRow, Library, Policy, UnratedItem, UserItemData};
use swiftly_proto::Id;

/// A sync cursor position. `seq` is the highest delivered revision. A cursor of another `epoch`, below
/// the tombstone horizon or of a `generation` the database does not know (every start has its own) is
/// expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyncPos {
    pub generation: u64,
    pub epoch: u32,
    pub seq: u64,
}

/// One change for a client.
#[derive(Debug, Clone, PartialEq)]
// Payload types are fixed by the contract; boxing would change them.
#[allow(clippy::large_enum_variant)]
#[non_exhaustive]
pub enum SyncChange {
    Item(ItemRow),
    /// Deleted, missing or no longer visible to this user.
    ItemRemoved {
        id: Id,
        library: Id,
    },
    UserData {
        item: Id,
        data: UserItemData,
    },
    Library(Library),
    /// The client drops every item of this library.
    LibraryRemoved {
        id: Id,
    },
}

/// A page of changes. `next` is the cursor to store; `has_more` says to ask again.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncBatch {
    pub changes: Vec<SyncChange>,
    pub next: SyncPos,
    pub has_more: bool,
}

/// Delta sync (synchronous like the other repo traits).
pub trait SyncRepo: Send + Sync {
    /// The current head position for `user`.
    fn position(&self, user: Id) -> Result<SyncPos>;
    /// Changes after `since` (`None` = first sync: every live visible row, no removals), at most
    /// about `limit` entries. An expired cursor is `Err(EngineError::CursorExpired)`.
    fn changes(&self, user: Id, since: Option<SyncPos>, limit: u32) -> Result<SyncBatch>;
}

/// The rating an item inherits: the first non-empty rating of its parent, then its grandparent
/// (episode -> season -> series). `lookup` loads an item by id.
pub fn inherited_rating(
    item: &ItemRow,
    mut lookup: impl FnMut(Id) -> Option<ItemRow>,
) -> Option<String> {
    let mut next = item.parent_id;
    for _ in 0..2 {
        let row = lookup(next?)?;
        if let Some(r) = row.official_rating.filter(|r| !r.is_empty()) {
            return Some(r);
        }
        next = row.parent_id;
    }
    None
}

/// Minimum age of an official rating, or `None` when it is not known. Covers US movie and TV
/// ratings, German FSK (`FSK 12`, `FSK-12`, `de/12`, `DE:12`), plain numbers (`12`, `12+`), the
/// letters other countries put around a number (`MA15+`, `R18+`, `12A`, `K-16`, `VM14`) and a
/// country in front of any of them (`US:R`, `AU-MA15+`).
pub fn rating_age(rating: &str) -> Option<u8> {
    let r = rating.trim().to_ascii_uppercase();
    plain_age(&r).or_else(|| {
        // `US:R`: the country says nothing about the age.
        let (country, rest) = r.split_once([':', '-', '/', '_', ' '])?;
        let is =
            (2..=3).contains(&country.len()) && country.bytes().all(|b| b.is_ascii_uppercase());
        is.then(|| plain_age(rest.trim())).flatten()
    })
}

fn plain_age(r: &str) -> Option<u8> {
    let age = match r {
        "G" | "TV-Y" | "TV-G" | "ALL" | "ALL AGES" => 0,
        // For everybody in GB, FR/BE, ES/PT, NO/SE and NL.
        "U" | "TP" | "ATP" | "SU" | "BTL" | "AL" => 0,
        "TV-Y7" | "TV-Y7-FV" => 7,
        "PG" | "TV-PG" => 8,
        "PG-13" => 13,
        "TV-14" => 14,
        "M" | "MA" => 15,
        "R" | "TV-MA" => 17,
        "NC-17" | "X" | "XXX" | "AO" => 18,
        _ => {
            if let Some(age) = ["TV-14-", "TV-MA-", "TV-PG-"]
                .iter()
                .zip([14, 17, 8])
                .find_map(|(p, age)| r.starts_with(p).then_some(age))
            {
                return Some(age);
            }
            let rest = ["FSK", "DEU", "DE", "GER"]
                .iter()
                .find_map(|p| r.strip_prefix(p))
                .or_else(|| {
                    // The letters some countries put before the number.
                    let digits = r.find(|c: char| c.is_ascii_digit())?;
                    let (letters, rest) = r.split_at(digits);
                    let letters = letters.trim_end_matches(['-', ' ']);
                    [
                        "", "MA", "M", "R", "RP", "X", "PG", "NC", "K", "VM", "TV", "S",
                    ]
                    .contains(&letters)
                    .then_some(rest)
                })
                .map(|t| t.trim_start_matches(['-', '/', ':', ' ', '_']))
                .unwrap_or(r);
            let n = rest.bytes().take_while(u8::is_ascii_digit).count();
            let (digits, after) = rest.split_at(n);
            if digits.is_empty() || !matches!(after.trim(), "" | "+" | "A" | "AP" | "PG") {
                return None;
            }
            digits.parse::<u8>().ok()?
        }
    };
    Some(age)
}

fn lower_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = tags
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Stands before a tag of a plugin where tags decide who may see a title. No tag has a control
/// character of its own.
pub const PLUGIN_MARK: char = '\u{1}';
/// Stands among the tags of a title while its NFO file, or that of its season or series, was not
/// read yet: nobody knows who may see it, so nobody with limits does.
pub const NFO_UNREAD: &str = "\u{1}\u{1}nfo";
/// The same while no rating is known for it and the look-up is still to come.
pub const RATING_UNREAD: &str = "\u{1}\u{1}rating";

impl Policy {
    /// The policy of an API key without a user: sees every library, no age limit (API-11).
    pub fn admin() -> Policy {
        Policy {
            is_administrator: true,
            ..Policy::default()
        }
    }

    /// The one visibility rule for items (lists, detail, sync): library enabled and rating within
    /// the limit. An unknown rating is visible only when [`Policy::hides_unrated`] says so; an
    /// unreadable limit hides everything.
    pub fn can_see(&self, item: &ItemRow) -> bool {
        self.can_see_inherited(item, || None)
    }

    /// `can_see` where an item without a rating of its own counts as rated when an ancestor
    /// (season, series) has one (Jellyfin's inherited rating). `ancestor` is asked only when the
    /// answer depends on it; see [`inherited_rating`]. Both the age limit and `block_unrated_items` inherit.
    pub fn can_see_inherited(
        &self,
        item: &ItemRow,
        ancestor: impl FnOnce() -> Option<String>,
    ) -> bool {
        if !self.can_see_library(item.library_id) {
            return false;
        }
        let hides_unrated = self.hides_unrated(item.kind);
        let own = item.official_rating.as_deref().filter(|r| !r.is_empty());
        if own.is_some() {
            self.rating_ok(own, hides_unrated)
        } else if self.parental_rating.is_some() || hides_unrated {
            self.rating_ok(ancestor().as_deref(), hides_unrated)
        } else {
            true
        }
    }

    /// Is a title of this kind hidden while its rating is missing or unreadable?
    pub fn hides_unrated(&self, kind: ItemKind) -> bool {
        self.limit_hides_unrated()
            || self
                .block_unrated_items
                .iter()
                .any(|u| u.kinds().contains(&kind))
    }

    /// The groups hidden while unrated, with those an age limit hides by itself.
    pub fn unrated_groups(&self) -> Vec<UnratedItem> {
        if self.limit_hides_unrated() {
            UnratedItem::ALL.to_vec()
        } else {
            self.block_unrated_items.clone()
        }
    }

    /// An admin's edit of age limit and unrated groups; `None` leaves a value alone. The list
    /// counts once it was changed. An account that gets its first limit without a change to the
    /// list hides every unrated title.
    pub fn set_parental(
        &mut self,
        limit: Option<Option<String>>,
        groups: Option<Vec<UnratedItem>>,
    ) {
        let first_limit = self.parental_rating.is_none() && matches!(limit, Some(Some(_)));
        let now = self.unrated_groups();
        // Clients send the whole policy back, in any order: the same groups are no edit.
        let edit = groups.filter(|g| g.len() != now.len() || g.iter().any(|u| !now.contains(u)));
        if first_limit {
            self.unrated_by_list = false;
        }
        if let Some(groups) = edit {
            self.unrated_by_list = true;
            self.block_unrated_items = groups;
        }
        if let Some(limit) = limit {
            self.parental_rating = limit;
        }
    }

    fn limit_hides_unrated(&self) -> bool {
        self.parental_rating.is_some() && !self.unrated_by_list
    }

    /// The item rule for a title that is not in the library (a Seerr title): its age rating
    /// against this user's limit and the unrated rule for `kind`. Same answers as `can_see` for
    /// a library item.
    pub fn allows_external_title(&self, kind: ItemKind, rating: Option<&str>) -> bool {
        self.rating_ok(rating, self.hides_unrated(kind))
    }

    /// True when titles from outside the library must be checked for this user.
    pub fn limits_external_titles(&self) -> bool {
        self.parental_rating.is_some()
            || self.block_unrated_items.iter().any(|u| {
                u.kinds()
                    .iter()
                    .any(|k| matches!(k, ItemKind::Movie | ItemKind::Series))
            })
    }

    /// The same rule as `can_see`, as a query filter. An unreadable age limit hides everything.
    pub fn visibility(&self) -> crate::model::Visibility {
        let mut libraries = (!self.enable_all_folders).then(|| self.enabled_folders.clone());
        let max_age = match self.parental_rating.as_deref() {
            None => None,
            Some(limit) => match rating_age(limit) {
                Some(age) => Some(age),
                None => {
                    libraries = Some(Vec::new());
                    Some(0)
                }
            },
        };
        let block_unrated = self.blocked_unrated_kinds();
        crate::model::Visibility {
            libraries,
            hidden_libraries: Vec::new(),
            max_age,
            unrated_by_list: self.unrated_by_list,
            block_unrated,
            blocked_tags: lower_tags(&self.blocked_tags),
            allowed_tags: lower_tags(&self.allowed_tags),
        }
    }

    /// Tag rule (Jellyfin `IsVisibleViaTags`): `tags` are the item's own tags and those of its
    /// season and series. A blocked tag hides the item; with allowed tags set, one of them is needed.
    /// A tag of a plugin (behind [`PLUGIN_MARK`]) can hide a title and never opens one.
    /// Also says no to a limited person while the title is unread ([`NFO_UNREAD`], [`RATING_UNREAD`]).
    pub fn tags_allow(&self, tags: &[String]) -> bool {
        let unread = |mark: &str| tags.iter().any(|t| t == mark);
        if (self.is_limited() && unread(NFO_UNREAD))
            || (self.parental_rating.is_some() && unread(RATING_UNREAD))
        {
            return false;
        }
        let have: Vec<String> = tags
            .iter()
            .map(|t| t.trim_start_matches(PLUGIN_MARK).trim().to_lowercase())
            .collect();
        let blocked = lower_tags(&self.blocked_tags);
        if blocked.iter().any(|b| have.contains(b)) {
            return false;
        }
        let allowed = lower_tags(&self.allowed_tags);
        allowed.is_empty()
            || tags
                .iter()
                .zip(&have)
                .any(|(t, h)| !t.starts_with(PLUGIN_MARK) && allowed.contains(h))
    }

    /// True when tags decide what this user sees.
    pub fn has_tag_rules(&self) -> bool {
        !self.blocked_tags.is_empty() || !self.allowed_tags.is_empty()
    }

    /// True when the rating or the tags of a title decide whether this user sees it.
    pub fn is_limited(&self) -> bool {
        self.parental_rating.is_some()
            || !self.block_unrated_items.is_empty()
            || self.has_tag_rules()
    }

    /// Schedule rule (Jellyfin `IsParentalScheduleAllowed`): no entries = always; else one entry
    /// must cover `weekday` (0 = Sunday) and `second_of_day`.
    pub fn schedule_allows(&self, weekday: u32, second_of_day: u32) -> bool {
        self.access_schedules.is_empty()
            || self.access_schedules.iter().any(|s| {
                s.day_of_week.covers(weekday)
                    && second_of_day >= s.start_minute.saturating_mul(60)
                    && second_of_day <= s.end_minute.saturating_mul(60)
            })
    }

    /// Device rule (Jellyfin `CanAccessDevice`): administrators and `enable_all_devices` pass;
    /// otherwise the device id must be listed.
    pub fn device_allowed(&self, device_id: &str) -> bool {
        self.is_administrator
            || self.enable_all_devices
            || self
                .enabled_devices
                .iter()
                .any(|d| d.eq_ignore_ascii_case(device_id))
    }

    /// May this user delete items of `library`? (`IsAuthorizedToDelete`.)
    pub fn may_delete_from(&self, library: Id) -> bool {
        self.enable_content_deletion || self.enable_content_deletion_from_folders.contains(&library)
    }

    /// Library part of `can_see`.
    pub fn can_see_library(&self, library: Id) -> bool {
        self.enable_all_folders || self.enabled_folders.contains(&library)
    }

    /// The item kinds hidden while unrated (the groups in `block_unrated_items`).
    pub fn blocked_unrated_kinds(&self) -> Vec<ItemKind> {
        let mut out: Vec<ItemKind> = self
            .block_unrated_items
            .iter()
            .flat_map(|u| u.kinds().iter().copied())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn rating_ok(&self, rating: Option<&str>, hides_unrated: bool) -> bool {
        let max = match self.parental_rating.as_deref().map(rating_age) {
            Some(None) => return false,
            Some(max) => max,
            None => None,
        };
        match (rating.and_then(rating_age), max) {
            (Some(age), Some(max)) => age <= max,
            (Some(_), None) => true,
            (None, _) => !hides_unrated,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod external_title_tests {
    use super::*;
    use crate::model::UnratedItem;

    fn limited(max: &str) -> Policy {
        Policy {
            parental_rating: Some(max.into()),
            ..Policy::default()
        }
    }

    #[test]
    fn a_limit_blocks_higher_and_unknown_ratings_like_the_library() {
        let p = limited("6");
        assert!(p.allows_external_title(ItemKind::Movie, Some("0")));
        assert!(p.allows_external_title(ItemKind::Movie, Some("G")));
        assert!(!p.allows_external_title(ItemKind::Movie, Some("R")));
        assert!(!p.allows_external_title(ItemKind::Movie, Some("16")));
        assert!(!p.allows_external_title(ItemKind::Movie, None));
        assert!(!p.allows_external_title(ItemKind::Movie, Some("  ")));
        assert!(p.limits_external_titles());
    }

    #[test]
    fn without_a_limit_only_the_unrated_block_hides_unknown_ratings() {
        let free = Policy::default();
        assert!(free.allows_external_title(ItemKind::Movie, None));
        assert!(free.allows_external_title(ItemKind::Movie, Some("NC-17")));
        assert!(!free.limits_external_titles());
        let strict = Policy {
            block_unrated_items: vec![UnratedItem::Movie],
            ..Policy::default()
        };
        assert!(strict.limits_external_titles());
        assert!(!strict.allows_external_title(ItemKind::Movie, None));
        assert!(strict.allows_external_title(ItemKind::Series, None));
        assert!(strict.allows_external_title(ItemKind::Movie, Some("R")));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod unrated_tests {
    use super::*;

    const MOVIE: ItemKind = ItemKind::Movie;

    #[test]
    fn with_the_list_in_charge_an_age_limit_judges_known_ratings_only() {
        let mut p = Policy {
            parental_rating: Some("6".into()),
            unrated_by_list: true,
            ..Policy::default()
        };
        assert!(p.allows_external_title(MOVIE, None));
        assert!(p.allows_external_title(MOVIE, Some("NR")));
        assert!(!p.allows_external_title(MOVIE, Some("16")));
        p.block_unrated_items = vec![UnratedItem::Movie];
        assert!(!p.allows_external_title(MOVIE, None));
        assert!(p.allows_external_title(ItemKind::Series, None));
        // A limit that cannot be read still hides everything.
        p.parental_rating = Some("nonsense".into());
        assert!(!p.allows_external_title(ItemKind::Series, None));
        assert!(!p.allows_external_title(ItemKind::Series, Some("0")));
    }

    #[test]
    fn a_first_limit_hides_unrated_until_the_list_is_edited() {
        // An imported person without a limit, whose policy a client sends back whole.
        let mut p = Policy {
            unrated_by_list: true,
            ..Policy::default()
        };
        p.set_parental(Some(Some("6".into())), Some(vec![]));
        assert!(p.hides_unrated(MOVIE));
        assert_eq!(p.unrated_groups(), UnratedItem::ALL.to_vec());
        // Another limit, the same groups in another order: still no edit.
        let mut same = UnratedItem::ALL.to_vec();
        same.reverse();
        p.set_parental(Some(Some("12".into())), Some(same));
        assert!(!p.unrated_by_list && p.hides_unrated(MOVIE));
        // The admin unblocks movies.
        let rest: Vec<_> = UnratedItem::ALL
            .into_iter()
            .filter(|u| *u != UnratedItem::Movie)
            .collect();
        p.set_parental(None, Some(rest));
        assert!(!p.hides_unrated(MOVIE) && p.hides_unrated(ItemKind::Series));
        // A later change of the limit keeps that choice; so does an import without the block.
        p.set_parental(Some(Some("6".into())), None);
        assert!(!p.hides_unrated(MOVIE));
        // Without a limit nothing the limit hid stays hidden.
        let mut q = Policy::default();
        q.set_parental(Some(Some("6".into())), None);
        let sent_back = q.unrated_groups();
        q.set_parental(Some(None), Some(sent_back));
        assert!(!q.hides_unrated(MOVIE));
    }

    #[test]
    fn unrated_groups_map_to_kinds_and_names_round_trip() {
        for u in UnratedItem::ALL {
            assert_eq!(UnratedItem::from_name(u.name()), Some(u));
        }
        assert_eq!(UnratedItem::from_name("movie"), Some(UnratedItem::Movie));
        assert_eq!(UnratedItem::from_name("nope"), None);
        let p = Policy {
            block_unrated_items: vec![UnratedItem::Series, UnratedItem::Movie, UnratedItem::Series],
            ..Policy::default()
        };
        let kinds = p.blocked_unrated_kinds();
        assert!(kinds.contains(&ItemKind::Episode) && kinds.contains(&ItemKind::Movie));
        assert!(!kinds.contains(&ItemKind::Track));
        assert_eq!(Policy::default().visibility().block_unrated, Vec::new());
    }

    fn fixture(kind: ItemKind) -> crate::model::ItemRow {
        crate::model::ItemRow {
            id: swiftly_proto::Id::from_bytes([1; 16]),
            library_id: swiftly_proto::Id::from_bytes([2; 16]),
            kind,
            parent_id: None,
            logical_key: String::new(),
            content_key: String::new(),
            title: "t".into(),
            original_title: None,
            sort_title: "t".into(),
            year: None,
            premiere_at: None,
            overview: None,
            tagline: None,
            runtime_ms: None,
            official_rating: None,
            community_rating: None,
            critic_rating: None,
            confidence: crate::enums::Confidence::Strict,
            locked_fields: Vec::new(),
            numbers: None,
            provider_ids: Vec::new(),
            added_at: 0,
            modified_at: 0,
            metadata_at: None,
            missing_since: None,
            files: Vec::new(),
            rev: 0,
        }
    }

    #[test]
    fn an_age_limit_alone_hides_every_unrated_kind_and_no_limit_hides_nothing() {
        // A person with an age limit sees no title without a rating (no
        // `block_unrated_items` needed); a person without a limit is unchanged.
        let kinds = [
            ItemKind::Movie,
            ItemKind::Video,
            ItemKind::Series,
            ItemKind::Season,
            ItemKind::Episode,
            ItemKind::Collection,
            ItemKind::Artist,
            ItemKind::Album,
            ItemKind::Track,
            ItemKind::Extra,
            ItemKind::Photo,
            ItemKind::Book,
            ItemKind::AudioBook,
        ];
        let limited = Policy {
            parental_rating: Some("12".into()),
            ..Policy::default()
        };
        let free = Policy::default();
        for kind in kinds {
            let mut item = fixture(kind);
            assert!(!limited.can_see(&item), "{kind:?} without a rating");
            assert!(free.can_see(&item), "{kind:?} without a limit");
            item.official_rating = Some("NR".into());
            assert!(
                !limited.can_see(&item),
                "{kind:?} with an unreadable rating"
            );
            item.official_rating = Some("6".into());
            assert!(limited.can_see(&item), "{kind:?} rated within the limit");
            item.official_rating = Some("16".into());
            assert!(!limited.can_see(&item), "{kind:?} rated above the limit");
        }
        // An unrated episode of a rated series inherits the rating and stays visible.
        let ep = fixture(ItemKind::Episode);
        assert!(limited.can_see_inherited(&ep, || Some("6".into())));
        assert!(!limited.can_see_inherited(&ep, || None));
        // The query filter agrees: a limit sets `max_age`, which hides a missing rating.
        assert_eq!(limited.visibility().max_age, Some(12));
        assert_eq!(free.visibility().max_age, None);
    }

    #[test]
    fn an_old_policy_json_without_the_new_fields_loads_with_everything_off() {
        let json = r#"{"is_administrator":false,"is_disabled":false,"is_hidden":false,
            "enable_all_folders":true,"enabled_folders":[],"enable_remote_access":true,
            "enable_media_playback":true,"enable_transcoding":true,"enable_content_downloading":true}"#;
        let p: Policy = serde_json::from_str(json).unwrap();
        assert!(p.block_unrated_items.is_empty());
        assert_eq!(p.remote_client_bitrate_limit, 0);
        assert_eq!(p, Policy::default());
    }
}
