//! Two entries of one library with the same number at TMDB or IMDb are versions of one film. They
//! share what a person watched, and are taken apart again when a number was wrong.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

struct S {
    _dir: tempfile::TempDir,
    st: Store,
    lib: Id,
    user: Id,
}

fn library(st: &Store, name: &str) -> Id {
    LibraryRepo::create(
        st,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: vec![PathBuf::from("/m").join(name)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
    .id
}

fn store() -> S {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = library(&st, "Movies");
    let user = UserRepo::create(
        &st,
        NewUser {
            name: "ann".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
    .id;
    S {
        _dir: dir,
        st,
        lib,
        user,
    }
}

impl S {
    fn up(&self, existing: Option<Id>, name: &str, folder: &str) -> ItemUpsert {
        ItemUpsert {
            library: self.lib,
            kind: ItemKind::Movie,
            parent: None,
            existing,
            logical_key: format!("movie:{name}:2009|{folder}"),
            content_key: format!("name:movie:{name}:2009"),
            title: name.into(),
            original_title: None,
            sort_title: name.into(),
            year: Some(2009),
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }
    }
    fn film(&self, name: &str) -> Id {
        ItemRepo::upsert_batch(&self.st, vec![self.up(None, name, name)]).unwrap()[0]
    }
    /// What the metadata job writes.
    fn number(&self, id: Id, provider: Provider, no: &str) {
        let patch = MetaPatch {
            provider_ids: vec![(provider, no.into())],
            ..MetaPatch::default()
        };
        self.st.apply_meta(id, patch, 5).unwrap();
    }
    /// What an administrator says.
    fn fix(&self, id: Id, no: &str) {
        let r = ProviderRef {
            item_id: id,
            provider: Provider::Tmdb,
            external_id: no.into(),
            confidence: Some(1.0),
            fetched_at: 9,
        };
        ProviderRefRepo::set(&self.st, r).unwrap();
    }
    fn key(&self, id: Id) -> String {
        ItemRepo::by_id(&self.st, id).unwrap().unwrap().content_key
    }
    fn mark(&self, id: Id, at: i64, f: impl FnOnce(&mut UserItemData)) {
        let mut d = self
            .data(id)
            .unwrap_or_else(|| UserItemData::new(self.user, self.key(id), at));
        d.updated_at = at;
        f(&mut d);
        UserItemDataRepo::set(&self.st, d).unwrap();
    }
    fn data(&self, id: Id) -> Option<UserItemData> {
        UserItemDataRepo::get(&self.st, self.user, &self.key(id)).unwrap()
    }
    fn state(&self, id: Id) -> (bool, bool) {
        self.data(id)
            .map_or((false, false), |d| (d.played, d.is_favorite))
    }
    fn versions(&self, id: Id) -> Vec<Id> {
        let mut of = self.st.versions_of(&[id]).unwrap();
        of.remove(&id).unwrap_or_default()
    }
}

#[test]
fn the_number_makes_versions_never_the_name() {
    let s = store();
    let (a, b, c) = (s.film("film"), s.film("film 4k"), s.film("other"));
    let twin = ItemRepo::upsert_batch(&s.st, vec![s.up(None, "film", "elsewhere")]).unwrap()[0];
    assert!(
        s.versions(a).is_empty(),
        "the same name is no reason: {twin}"
    );
    s.number(a, Provider::Tmdb, "10");
    s.number(b, Provider::Tmdb, "10");
    s.number(c, Provider::Tmdb, "11");
    assert_eq!((s.versions(a), s.versions(b)), (vec![b], vec![a]));
    assert!(s.versions(c).is_empty());
    // Another library is another shelf.
    let other = S {
        _dir: tempfile::tempdir().unwrap(),
        st: s.st.clone(),
        lib: library(&s.st, "More"),
        user: s.user,
    };
    let d = other.film("film");
    s.number(d, Provider::Tmdb, "10");
    assert_eq!((s.versions(a), s.versions(d)), (vec![b], vec![]));
}

#[test]
fn imdb_joins_where_tmdb_does_not_contradict() {
    let s = store();
    let (a, b, c) = (s.film("a"), s.film("b"), s.film("c"));
    for x in [a, b, c] {
        s.number(x, Provider::Imdb, "tt7");
    }
    s.number(a, Provider::Tmdb, "10");
    assert_eq!(s.versions(a).len(), 2);
    // Two films with one IMDb number by mistake: TMDB decides, and who has no number there is
    // counted to neither.
    s.number(b, Provider::Tmdb, "11");
    for x in [a, b, c] {
        assert!(s.versions(x).is_empty());
    }
}

#[test]
fn what_was_watched_of_both_counts_for_both() {
    let s = store();
    let (a, b) = (s.film("der film"), s.film("the film"));
    s.mark(a, 10, |d| d.played = true);
    s.mark(b, 11, |d| d.is_favorite = true);
    s.number(a, Provider::Tmdb, "10");
    assert_eq!((s.state(a), s.state(b)), ((true, false), (false, true)));
    s.number(b, Provider::Tmdb, "10");
    assert_eq!((s.state(a), s.state(b)), ((true, true), (true, true)));
    // A rescan reads the names again and changes nothing.
    for (id, name) in [(a, "der film"), (b, "the film")] {
        ItemRepo::upsert_batch(&s.st, vec![s.up(Some(id), name, name)]).unwrap();
    }
    assert_eq!(s.key(a), s.key(b));
    assert_eq!((s.state(a), s.state(b)), ((true, true), (true, true)));
}

#[test]
fn a_wrong_number_is_taken_apart_with_what_each_had() {
    let s = store();
    let (a, b) = (s.film("one"), s.film("two"));
    s.mark(a, 10, |d| d.played = true);
    s.mark(b, 11, |d| d.is_favorite = true);
    s.number(a, Provider::Tmdb, "10");
    s.number(b, Provider::Tmdb, "10");
    assert_eq!(s.state(b), (true, true));
    s.fix(b, "12");
    assert!(s.versions(a).is_empty());
    assert_eq!((s.state(a), s.state(b)), ((true, false), (false, true)));
    assert_eq!(s.key(a), "name:movie:one:2009");
    assert_eq!(s.key(b), "name:movie:two:2009");
}

#[test]
fn what_was_watched_since_stays_with_the_film_that_stays() {
    let s = store();
    let (a, b) = (s.film("one"), s.film("two"));
    s.number(a, Provider::Tmdb, "10");
    s.number(b, Provider::Tmdb, "10");
    s.mark(a, 50, |d| d.played = true);
    assert_eq!(s.state(b), (true, false));
    s.fix(b, "12");
    assert_eq!((s.state(a), s.state(b)), ((true, false), (false, false)));
}

#[test]
fn a_version_deleted_for_good_leaves_its_marks_and_places_to_the_other() {
    let s = store();
    let (a, b) = (s.film("der film"), s.film("the film"));
    s.mark(b, 11, |d| d.played = true);
    let set = s.st.create_collection(s.lib, "Set", None, 1).unwrap();
    s.st.add_collection_items(set, &[b], 1).unwrap();
    let list = Id::from_bytes([9; 16]);
    let entry = NewEntry {
        item: b,
        content_key: s.key(b),
    };
    PlaylistRepo::create_playlist(
        &s.st,
        Playlist {
            id: list,
            owner: s.user,
            name: "List".into(),
            media: PlaylistMedia::Video,
            created_at: 1,
            updated_at: 1,
            entry_count: 0,
            rule: None,
        },
        vec![entry],
    )
    .unwrap();
    s.number(a, Provider::Tmdb, "10");
    s.number(b, Provider::Tmdb, "10");
    ItemRepo::mark_missing(&s.st, &[b], 100).unwrap();
    assert_eq!(s.state(a), (true, false));
    ItemRepo::purge_missing_before(&s.st, 200).unwrap();
    assert_eq!(s.state(a), (true, false));
    assert_eq!(s.key(a), "name:movie:der film:2009", "alone again");
    assert_eq!(s.st.collection_members(set).unwrap(), [a]);
    assert_eq!(ItemRepo::by_id(&s.st, b).unwrap().unwrap().id, a);
    let entries = PlaylistRepo::entries(&s.st, list).unwrap();
    assert_eq!(entries[0].item, Some(a));
}

#[test]
fn a_renamed_folder_joins_again_once_its_number_is_known() {
    let s = store();
    let (a, b) = (s.film("der film"), s.film("the film"));
    s.mark(a, 10, |d| d.played = true);
    s.number(a, Provider::Tmdb, "10");
    s.number(b, Provider::Tmdb, "10");
    // Another name on disk: the automatic match goes, the film stands alone until it is looked up.
    ItemRepo::upsert_batch(&s.st, vec![s.up(Some(b), "the picture", "x")]).unwrap();
    assert!(s.versions(a).is_empty());
    assert_eq!((s.state(a), s.state(b)), ((true, false), (false, false)));
    s.number(b, Provider::Tmdb, "10");
    assert_eq!((s.versions(a), s.state(b)), (vec![b], (true, false)));
}

impl S {
    /// Another library of the same server.
    fn shelf(&self, name: &str) -> S {
        S {
            _dir: tempfile::tempdir().unwrap(),
            st: self.st.clone(),
            lib: library(&self.st, name),
            user: self.user,
        }
    }
    fn both(&self, a: Id, b: Id) {
        self.number(a, Provider::Tmdb, "10");
        self.number(b, Provider::Tmdb, "10");
    }
}

/// A copy in another library goes on sharing, and nothing newer is lost to what it had.
#[test]
fn a_copy_in_another_library_shares_before_with_and_after_the_versions() {
    for gone in ["deleted", "matched again"] {
        let s = store();
        let more = s.shelf("More");
        let (a, b, copy) = (s.film("film"), s.film("film 4k"), more.film("film"));
        s.mark(a, 10, |d| d.position_ms = 60_000);
        assert_eq!(s.key(a), s.key(copy));
        s.both(a, b);
        assert_eq!(s.key(a), s.key(copy), "joined, and still one state");
        s.mark(b, 50, |d| {
            d.played = true;
            d.position_ms = 0;
            d.last_played_at = Some(50);
        });
        assert_eq!(s.state(copy), (true, false));
        if gone == "deleted" {
            ItemRepo::mark_missing(&s.st, &[b], 100).unwrap();
            ItemRepo::purge_missing_before(&s.st, 200).unwrap();
        } else {
            s.fix(b, "12");
        }
        for x in [a, copy] {
            assert_eq!(s.key(x), "name:movie:film:2009", "{gone}");
            assert_eq!(s.state(x), (true, false), "{gone}");
            assert_eq!(s.data(x).unwrap().position_ms, 0, "{gone}");
        }
    }
}

/// The key a film had before is still in use in another library, with what was marked there.
#[test]
fn what_was_watched_last_is_kept_when_a_version_goes() {
    for gone in ["deleted", "matched again"] {
        let s = store();
        let more = s.shelf("More");
        let (a, b, _copy) = (s.film("film"), s.film("film 4k"), more.film("film"));
        s.mark(a, 10, |d| d.position_ms = 60_000);
        s.both(a, b);
        s.mark(a, 50, |d| {
            d.played = true;
            d.position_ms = 0;
            d.last_played_at = Some(50);
        });
        if gone == "deleted" {
            ItemRepo::mark_missing(&s.st, &[b], 100).unwrap();
            ItemRepo::purge_missing_before(&s.st, 200).unwrap();
        } else {
            s.fix(b, "12");
        }
        assert_eq!(s.state(a), (true, false), "{gone}");
        assert_eq!(s.data(a).unwrap().position_ms, 0, "{gone}");
    }
}

#[test]
fn a_third_film_with_a_wrong_number_leaves_nothing_behind() {
    let s = store();
    let (a, b, c) = (s.film("one"), s.film("one 4k"), s.film("three"));
    s.mark(a, 10, |d| d.is_favorite = true);
    s.mark(c, 11, |d| d.played = true);
    s.both(a, b);
    s.number(c, Provider::Tmdb, "10");
    assert_eq!(s.state(a), (true, true));
    s.fix(c, "12");
    assert_eq!(s.versions(a), [b]);
    assert_eq!((s.state(a), s.state(b)), ((false, true), (false, true)));
    assert_eq!(s.state(c), (true, false));
    // The same when they were watched between the two: that is theirs, the mark of C is not.
    let s = store();
    let (a, b, c) = (s.film("one"), s.film("one 4k"), s.film("three"));
    s.mark(c, 11, |d| d.played = true);
    s.both(a, b);
    s.mark(b, 20, |d| d.is_favorite = true);
    s.number(c, Provider::Tmdb, "10");
    s.fix(c, "12");
    assert_eq!((s.state(a), s.state(b)), ((false, true), (false, true)));
    assert_eq!(s.state(c), (true, false));
    // Nothing of their own: nothing stays.
    let s = store();
    let (a, b, c) = (s.film("one"), s.film("one 4k"), s.film("three"));
    s.mark(c, 11, |d| d.played = true);
    s.both(a, b);
    s.number(c, Provider::Tmdb, "10");
    s.fix(c, "12");
    assert_eq!((s.state(a), s.state(b)), ((false, false), (false, false)));
    // Watched after C came in: it stays with the two, C has its own back.
    s.number(c, Provider::Tmdb, "12");
    s.fix(c, "10");
    s.mark(a, 90, |d| d.is_favorite = true);
    s.fix(c, "12");
    assert!(s.state(a).1 && s.state(b).1);
    assert_eq!(s.state(c), (true, false));
}

#[test]
fn both_versions_gone_and_one_comes_back() {
    let s = store();
    let (a, b) = (s.film("film"), s.film("film 4k"));
    s.both(a, b);
    s.mark(a, 20, |d| d.played = true);
    ItemRepo::mark_missing(&s.st, &[a, b], 100).unwrap();
    ItemRepo::purge_missing_before(&s.st, 200).unwrap();
    let back = s.film("film");
    assert_eq!(s.state(back), (true, false));
}

#[test]
fn films_of_one_name_and_two_numbers_keep_to_their_own_versions() {
    let s = store();
    let more = s.shelf("More");
    let (a, b, stranger) = (s.film("film"), s.film("film 4k"), more.film("film"));
    s.number(stranger, Provider::Tmdb, "99");
    s.mark(stranger, 10, |d| d.is_favorite = true);
    s.both(a, b);
    s.mark(b, 20, |d| d.played = true);
    assert_eq!(s.state(stranger), (false, true));
    assert_eq!(s.state(a), (true, true));
    s.fix(b, "12");
    assert!(s.state(a).0);
}
