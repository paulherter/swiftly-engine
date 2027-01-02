//! What people did with a song, an album or an artist stays with it, whatever way it goes (real
//! database, real scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::follow::ArtistFollowRepo;
use engine_domain::{
    Id, ItemKind, ItemRepo, ItemRow, LibraryKind, MetaRepo, MusicTags, NewEntry, PlayEvent,
    PlayEventRepo, Playlist, PlaylistMedia, PlaylistRepo, Provider, ProviderRef, ProviderRefRepo,
    UserItemData, UserItemDataRepo,
};

use crate::keep::World;

const LISA: &str = "9d5cbbd6-5c6b-4f1a-8f8b-1a1a1a1a1a1a";
const LISA_JP: &str = "a1b2c3d4-0000-4000-8000-2b2b2b2b2b2b";

/// The tags of a song.
#[derive(Clone)]
struct Song {
    title: &'static str,
    artist: &'static str,
    album: &'static str,
    no: u32,
    id: Option<&'static str>,
}

const fn song(title: &'static str, artist: &'static str, album: &'static str, no: u32) -> Song {
    Song {
        title,
        artist,
        album,
        no,
        id: None,
    }
}

impl Song {
    fn by(mut self, id: &'static str) -> Song {
        self.id = Some(id);
        self
    }
}

struct Case {
    w: World,
    user: Id,
    list: Id,
    collection: Id,
    /// Counts up: no two writes of a file are of one size.
    size: std::cell::Cell<usize>,
}

/// Every song the case starts with, and one of somebody else.
fn case(songs: &[(&str, Song)]) -> Case {
    let w = World::new(LibraryKind::Music, 1);
    let c = Case {
        user: w.user(),
        list: Id::from_bytes([7; 16]),
        collection: MetaRepo::create_collection(&w.store, w.lib.id, "Best of", None, 1).unwrap(),
        size: std::cell::Cell::new(10),
        w,
    };
    for (at, s) in songs {
        c.write(at, s, 60_000);
    }
    c.write(
        "Solo/Alone/solo.flac",
        &song("Solo", "Solo", "Alone", 1),
        9_000,
    );
    c.w.scan();
    c
}

impl Case {
    /// Writes a file with these tags, as a tagger does: another size, another date.
    fn write(&self, at: &str, s: &Song, ms: i64) {
        let name = at.rsplit('/').next().unwrap().to_owned();
        let tags = MusicTags {
            title: Some(s.title.into()),
            artist: Some(s.artist.into()),
            album_artist: Some(s.artist.into()),
            album: Some(s.album.into()),
            track: Some(s.no),
            mb_artist_id: s.id.map(str::to_owned),
            mb_album_artist_id: s.id.map(str::to_owned),
            ..MusicTags::default()
        };
        self.w.probe.tags.lock().unwrap().insert(name.clone(), tags);
        self.w.probe.durations.lock().unwrap().insert(name, ms);
        self.size.set(self.size.get() + 1);
        self.w.roots[0].file(at, &vec![b'x'; self.size.get()]);
    }

    fn remove(&self, at: &str) {
        std::fs::remove_file(self.w.roots[0].0.join(at)).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        let (root, name) = (&self.w.roots[0].0, |p: &str| {
            p.rsplit('/').next().unwrap().to_owned()
        });
        std::fs::create_dir_all(root.join(to).parent().unwrap()).unwrap();
        std::fs::rename(root.join(from), root.join(to)).unwrap();
        let tags = self.w.probe.tags.lock().unwrap().get(&name(from)).cloned();
        if let Some(t) = tags {
            self.w.probe.tags.lock().unwrap().insert(name(to), t);
        }
    }

    fn find(&self, kind: ItemKind, title: &str) -> ItemRow {
        let all = self.w.live(kind);
        let mut hit = all.iter().filter(|i| i.title == title);
        let one = hit.next().unwrap_or_else(|| panic!("no {title}"));
        assert!(hit.next().is_none(), "{title} is there twice");
        one.clone()
    }

    fn artist_of(&self, song: &str) -> ItemRow {
        let up = |i: ItemRow| {
            let up = ItemRepo::by_id(&self.w.store, i.parent_id.unwrap()).unwrap();
            up.unwrap()
        };
        up(up(self.find(ItemKind::Track, song)))
    }

    /// Heart, rating, plays, last played.
    fn love(&self, i: &ItemRow) {
        let mut d = UserItemData::new(self.user, i.content_key.clone(), 5);
        (d.is_favorite, d.rating) = (true, Some(8.0));
        (d.played, d.play_count, d.last_played_at) = (true, 3, Some(7));
        UserItemDataRepo::set(&self.w.store, d).unwrap();
    }

    /// All that can hang on a song.
    fn use_songs(&self, titles: &[&str]) {
        let songs: Vec<ItemRow> = titles
            .iter()
            .map(|t| self.find(ItemKind::Track, t))
            .collect();
        for (n, s) in songs.iter().enumerate() {
            self.love(s);
            MetaRepo::add_collection_items(&self.w.store, self.collection, &[s.id], 1).unwrap();
            let asked = ProviderRef {
                item_id: s.id,
                provider: Provider::MusicBrainzRecording,
                external_id: format!("recording of {}", s.title),
                confidence: Some(0.9),
                fetched_at: 1,
            };
            ProviderRefRepo::set(&self.w.store, asked).unwrap();
            let played = PlayEvent {
                id: Id::from_bytes([n as u8 + 1; 16]),
                user_id: self.user,
                item_id: s.id,
                kind: "stop".into(),
                position_ms: 60_000,
                method: String::new(),
                client: String::new(),
                device_name: String::new(),
                at: 7,
                watched_ms: 60_000,
                completed: true,
                title: String::new(),
            };
            PlayEventRepo::insert(&self.w.store, played).unwrap();
        }
        let entry = |s: &ItemRow| NewEntry {
            item: s.id,
            content_key: s.content_key.clone(),
        };
        let list = Playlist {
            id: self.list,
            owner: self.user,
            name: "Mine".into(),
            media: PlaylistMedia::Audio,
            created_at: 1,
            updated_at: 1,
            entry_count: 0,
            rule: None,
        };
        let entries = songs.iter().map(entry).collect();
        PlaylistRepo::create_playlist(&self.w.store, list, entries).unwrap();
    }

    fn loved(&self, i: &ItemRow) -> bool {
        let d = UserItemDataRepo::get(&self.w.store, self.user, &i.content_key).unwrap();
        d.is_some_and(|d| {
            let all = (d.is_favorite, d.rating, d.played, d.play_count);
            all == (true, Some(8.0), true, 3) && d.last_played_at == Some(7)
        })
    }

    /// The songs have all of it still, in the order of the playlist. `was`: what they are called now.
    fn assert_kept(&self, was: &[(&str, &str)], case: &str) {
        let now: Vec<ItemRow> = was
            .iter()
            .map(|(_, t)| self.find(ItemKind::Track, t))
            .collect();
        for ((old, _), s) in was.iter().zip(&now) {
            assert!(self.loved(s), "{case}: {old} lost heart, rating or plays");
            let refs = ProviderRefRepo::list(&self.w.store, s.id).unwrap();
            let asked = format!("recording of {old}");
            assert!(
                refs.iter().any(|r| r.external_id == asked),
                "{case}: the request of {old} does not find it"
            );
        }
        let ids: Vec<Id> = now.iter().map(|i| i.id).collect();
        let entries = PlaylistRepo::entries(&self.w.store, self.list).unwrap();
        let listed: Vec<Id> = entries.iter().filter_map(|e| e.item).collect();
        assert_eq!(listed, ids, "{case}: the playlist");
        // What a playlist knows a song by when its entry is made anew is up to date too.
        let keys = self.w.store.db().read_blocking(|c| {
            let sql = "SELECT content_key FROM playlist_entry ORDER BY pos";
            let mut s = c.prepare(sql).unwrap();
            let all = s.query_map([], |r| r.get(0)).unwrap();
            Ok(all.collect::<Result<Vec<String>, _>>().unwrap())
        });
        let want: Vec<String> = now.iter().map(|i| i.content_key.clone()).collect();
        assert_eq!(keys.unwrap(), want, "{case}: the keys of the playlist");
        let members = MetaRepo::collection_members(&self.w.store, self.collection).unwrap();
        for s in &now {
            assert!(members.contains(&s.id), "{case}: the collection");
        }
        let mut played: Vec<Id> = PlayEventRepo::recent(&self.w.store, 100)
            .unwrap()
            .into_iter()
            .map(|e| e.item_id)
            .collect();
        played.sort();
        let mut want = ids;
        want.sort();
        assert_eq!(played, want, "{case}: the history");
    }
}

const ALTER: Song = song("New Woman", "LISA", "Alter Ego", 1);
const LANDER: Song = song("Homura", "LiSA", "LANDER", 1);

/// Nothing tells the two apart: loose folders, no ids.
fn mixed() -> Case {
    let c = case(&[("1/a.flac", ALTER), ("2/b.flac", LANDER)]);
    assert_eq!(c.artist_of("New Woman").id, c.artist_of("Homura").id);
    c.use_songs(&["New Woman", "Homura", "Solo"]);
    c
}

const ALL: [(&str, &str); 3] = [
    ("New Woman", "New Woman"),
    ("Homura", "Homura"),
    ("Solo", "Solo"),
];

/// A tagger writes the ids into the files: another size, another date, another artist.
#[test]
fn a_song_keeps_all_of_it_when_its_artist_is_parted() {
    for order in [[0, 1], [1, 0]] {
        for at_once in [true, false] {
            let c = mixed();
            let both = c.artist_of("Homura");
            c.love(&both);
            for a in ["Alter Ego", "LANDER"] {
                c.love(&c.find(ItemKind::Album, a));
            }
            ArtistFollowRepo::follow(&c.w.store, c.user, both.id, 3).unwrap();
            for n in order {
                let files = [
                    ("1/a.flac", ALTER.by(LISA)),
                    ("2/b.flac", LANDER.by(LISA_JP)),
                ];
                c.write(files[n].0, &files[n].1, 60_000);
                if !at_once {
                    c.w.scan();
                }
            }
            c.w.scan();
            let case = format!("{order:?}, at once: {at_once}");
            let (a, b) = (c.artist_of("New Woman"), c.artist_of("Homura"));
            assert_ne!(a.id, b.id, "{case}");
            c.assert_kept(&ALL, &case);
            for album in ["Alter Ego", "LANDER"] {
                assert!(c.loved(&c.find(ItemKind::Album, album)), "{case}: {album}");
            }
            // Both were liked with songs of theirs: nobody can say who was meant.
            for artist in [&a, &b] {
                assert!(c.loved(artist), "{case}: {}", artist.title);
                let who = ArtistFollowRepo::followers(&c.w.store, artist.id).unwrap();
                assert_eq!(who, [c.user], "{case}: follows {}", artist.title);
            }
            c.w.scan();
            c.assert_kept(&ALL, &case);
        }
    }
}

/// The heart of an artist who was two goes to the one whose songs the person hears.
#[test]
fn the_heart_of_an_artist_who_is_parted_goes_to_the_one_who_was_meant() {
    for (heard, other) in [("Homura", "New Woman"), ("New Woman", "Homura")] {
        let c = case(&[("1/a.flac", ALTER), ("2/b.flac", LANDER)]);
        let both = c.artist_of("Homura");
        c.love(&both);
        ArtistFollowRepo::follow(&c.w.store, c.user, both.id, 3).unwrap();
        c.love(&c.find(ItemKind::Track, heard));
        c.write("1/a.flac", &ALTER.by(LISA), 60_000);
        c.write("2/b.flac", &LANDER.by(LISA_JP), 60_000);
        c.w.scan();
        let (meant, not) = (c.artist_of(heard), c.artist_of(other));
        assert!(c.loved(&meant), "{heard}");
        assert!(!c.loved(&not), "{other}");
        let follows = ArtistFollowRepo::followed(&c.w.store, c.user).unwrap();
        assert_eq!(follows, [(meant.id, 3)], "{heard}");
    }
}

/// Both had an album of one name, which was one: each of the two has the heart.
#[test]
fn an_album_that_is_parted_is_liked_on_both_sides() {
    let (one, two) = (
        song("New Woman", "LISA", "Best", 1),
        song("Homura", "LiSA", "Best", 2),
    );
    let c = case(&[("1/a.flac", one.clone()), ("2/b.flac", two.clone())]);
    c.love(&c.find(ItemKind::Album, "Best"));
    c.write("1/a.flac", &one.by(LISA), 60_000);
    c.write("2/b.flac", &two.by(LISA_JP), 60_000);
    c.w.scan();
    let albums = c.w.live(ItemKind::Album);
    let best: Vec<&ItemRow> = albums.iter().filter(|a| a.title == "Best").collect();
    assert_eq!(best.len(), 2);
    assert!(best.iter().all(|a| c.loved(a)));
}

#[test]
fn a_song_keeps_all_of_it_when_its_album_is_moved() {
    let c = mixed();
    c.rename("2/b.flac", "Music of LiSA/LANDER (2022)/b.flac");
    c.w.scan();
    c.assert_kept(&ALL, "moved");
    // Moved and tagged anew in one go, as Picard does.
    c.rename(
        "Music of LiSA/LANDER (2022)/b.flac",
        "LiSA/LANDER/01 Homura.flac",
    );
    c.write("LiSA/LANDER/01 Homura.flac", &LANDER.by(LISA_JP), 60_000);
    c.w.scan();
    c.assert_kept(&ALL, "moved and tagged");
}

#[test]
fn a_song_keeps_all_of_it_when_its_file_is_renamed() {
    let c = mixed();
    c.rename("2/b.flac", "2/01 - Homura.flac");
    c.w.scan();
    c.assert_kept(&ALL, "renamed");
}

#[test]
fn a_song_keeps_all_of_it_when_a_better_file_takes_its_place() {
    // In one go, with and without the id that parts the artist.
    for s in [LANDER, LANDER.by(LISA_JP)] {
        let c = mixed();
        c.remove("2/b.flac");
        c.write("2/better.flac", &s, 60_400);
        c.w.scan();
        c.assert_kept(&ALL, "replaced");
        // Under the same name.
        c.write("2/better.flac", &s, 61_000);
        c.w.scan();
        c.assert_kept(&ALL, "replaced in place");
    }
    // The better one is there for a while before the old one goes.
    for s in [LANDER, LANDER.by(LISA_JP)] {
        let c = mixed();
        c.write("2 new/better.flac", &s, 60_400);
        c.w.scan();
        c.remove("2/b.flac");
        c.w.scan();
        c.assert_kept(&ALL, "replaced later");
    }
}

#[test]
fn a_song_keeps_all_of_it_when_its_tags_change() {
    let changes = [
        ("the title", song("HOMURA!", "LiSA", "LANDER", 1)),
        (
            "a typing mistake",
            song("Homura (Flame)", "LiSA", "LANDER", 1),
        ),
        ("the number", song("Homura", "LiSA", "LANDER", 4)),
        ("the album", song("Homura", "LiSA", "LANDER (Deluxe)", 1)),
        ("the artist", song("Homura", "Lisa Oribe", "LANDER", 1)),
        ("the id", LANDER.by(LISA_JP)),
    ];
    for (what, s) in changes {
        let c = mixed();
        c.write("2/b.flac", &s, 60_000);
        c.w.scan();
        // Only how it is written: the title stays as it was.
        let title = if what == "the title" {
            "Homura"
        } else {
            s.title
        };
        let now = [ALL[0], ("Homura", title), ALL[2]];
        c.assert_kept(&now, what);
    }
}

#[test]
fn a_song_keeps_all_of_it_when_two_artists_become_one() {
    let c = case(&[
        ("1/a.flac", ALTER.by(LISA)),
        ("2/b.flac", song("Money", "LiSA", "Lalisa", 1).by(LISA_JP)),
    ]);
    c.use_songs(&["New Woman", "Money", "Solo"]);
    let wrong = c.artist_of("Money");
    assert_ne!(wrong.id, c.artist_of("New Woman").id);
    c.love(&wrong);
    c.love(&c.find(ItemKind::Album, "Lalisa"));
    ArtistFollowRepo::follow(&c.w.store, c.user, wrong.id, 3).unwrap();
    c.write(
        "2/b.flac",
        &song("Money", "LISA", "Lalisa", 1).by(LISA),
        60_000,
    );
    c.w.scan();
    let one = c.artist_of("Money");
    assert_eq!(one.id, c.artist_of("New Woman").id);
    c.assert_kept(&[ALL[0], ("Money", "Money"), ALL[2]], "merged");
    assert!(c.loved(&one), "the heart of the one who is gone");
    assert!(c.loved(&c.find(ItemKind::Album, "Lalisa")));
    let follows = ArtistFollowRepo::followed(&c.w.store, c.user).unwrap();
    assert!(follows.contains(&(one.id, 3)), "{follows:?}");
}

/// Another song under the name of an old file is another song.
#[test]
fn another_song_in_the_place_of_a_file_starts_clean() {
    let c = mixed();
    c.write("2/b.flac", &song("Gurenge", "LiSA", "LEO-NiNE", 2), 237_000);
    c.w.scan();
    let now = c.find(ItemKind::Track, "Gurenge");
    assert!(!c.loved(&now));
}
