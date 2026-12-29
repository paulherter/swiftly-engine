//! A small Plex library database built in the test from the table layout of PMS 1.43 (`fixtures/plex/schema-1.43.sql`,
//! columns only, no data) and a few rows of made-up content.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

pub const SCHEMA: &str = include_str!("../../fixtures/plex/schema-1.43.sql");

pub struct Px {
    pub c: Connection,
    pub path: PathBuf,
}

impl Px {
    pub fn create(dir: &Path) -> Px {
        Px::create_with(dir, SCHEMA)
    }

    pub fn create_with(dir: &Path, schema: &str) -> Px {
        let path = dir.join("com.plexapp.plugins.library.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(schema).unwrap();
        Px { c, path }
    }

    pub fn account(&self, id: i64, name: &str) {
        self.c
            .execute(
                "INSERT INTO accounts(id, name) VALUES (?1, ?2)",
                params![id, name],
            )
            .unwrap();
    }

    pub fn section(&self, id: i64, name: &str, ty: i64) {
        self.c
            .execute(
                "INSERT INTO library_sections(id, name, section_type) VALUES (?1, ?2, ?3)",
                params![id, name, ty],
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn item(
        &self,
        id: i64,
        section: Option<i64>,
        parent: Option<i64>,
        ty: i64,
        guid: &str,
        title: &str,
        year: Option<i64>,
        index: Option<i64>,
        added: i64,
    ) {
        self.c
            .execute(
                "INSERT INTO metadata_items(id, library_section_id, parent_id, metadata_type, guid, title, year, \"index\", added_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![id, section, parent, ty, guid, title, year, index, added],
            )
            .unwrap();
    }

    /// One media version of an item with one file; call twice for two versions.
    pub fn file(&self, item: i64, media_id: i64, file: &str) {
        self.c
            .execute(
                "INSERT INTO media_items(id, metadata_item_id) VALUES (?1, ?2)",
                params![media_id, item],
            )
            .unwrap();
        self.c
            .execute(
                "INSERT INTO media_parts(media_item_id, file) VALUES (?1, ?2)",
                params![media_id, file],
            )
            .unwrap();
    }

    fn tag(&self, id: i64, text: &str, ty: i64) {
        self.c
            .execute(
                "INSERT INTO tags(id, tag, tag_type) VALUES (?1, ?2, ?3)",
                params![id, text, ty],
            )
            .unwrap();
    }

    /// `imdb://tt1`, `tmdb://2` ... as current Plex stores them (tag type 314).
    pub fn external(&self, tag_id: i64, item: i64, text: &str) {
        self.tag(tag_id, text, 314);
        self.c
            .execute(
                "INSERT INTO taggings(metadata_item_id, tag_id) VALUES (?1, ?2)",
                params![item, tag_id],
            )
            .unwrap();
    }

    pub fn collection(&self, tag_id: i64, name: &str, members: &[i64]) {
        self.tag(tag_id, name, 2);
        for (i, m) in members.iter().enumerate() {
            self.c
                .execute(
                    "INSERT INTO taggings(metadata_item_id, tag_id, \"index\") VALUES (?1, ?2, ?3)",
                    params![m, tag_id, i as i64],
                )
                .unwrap();
        }
    }

    pub fn playlist(&self, id: i64, title: &str, members: &[i64]) {
        self.item(
            id,
            None,
            None,
            15,
            &format!("com.plexapp.agents.none://{id}"),
            title,
            None,
            None,
            0,
        );
        for (i, m) in members.iter().enumerate() {
            self.c
                .execute(
                    "INSERT INTO play_queue_generators(playlist_id, metadata_item_id, \"order\", created_at, updated_at) VALUES (?1, ?2, ?3, 0, 0)",
                    params![id, m, 1000.0 * (i as f64 + 1.0)],
                )
                .unwrap();
        }
    }

    pub fn setting(
        &self,
        account: i64,
        guid: &str,
        rating: Option<f64>,
        offset: Option<i64>,
        count: Option<i64>,
        last: Option<i64>,
    ) {
        self.c
            .execute(
                "INSERT INTO metadata_item_settings(account_id, guid, rating, view_offset, view_count, last_viewed_at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![account, guid, rating, offset, count, last],
            )
            .unwrap();
    }
}

/// Plex ids: movies 1-6, series 10, season 11, episode 12, artist 20, playlist 30.
/// 4 and 5 share one guid ("twin"); 6 has two files; 3 has a path the engine cannot find.
pub fn plex(dir: &Path) -> Px {
    let px = Px::create(dir);
    px.account(1, "Owner");
    px.account(2, "Anna");
    px.account(3, "Ben");
    px.section(1, "Movies", 1);
    px.section(2, "Shows", 2);
    px.section(3, "Music", 8);
    px.item(
        1,
        Some(1),
        None,
        1,
        "plex://movie/heat",
        "Heat",
        Some(1995),
        None,
        1_700_000_000,
    );
    px.file(1, 101, "/media/Filme/Heat (1995)/Heat.mkv");
    px.external(901, 1, "tmdb://949");
    px.external(902, 1, "imdb://tt0113277");
    px.item(
        2,
        Some(1),
        None,
        1,
        "plex://movie/alien",
        "Alien",
        Some(1979),
        None,
        1_690_000_000,
    );
    px.file(2, 102, "/media/Filme/Alien (1979)/Alien.mkv");
    px.item(
        3,
        Some(1),
        None,
        1,
        "plex://movie/dune",
        "Dune",
        Some(2021),
        None,
        1_680_000_000,
    );
    px.file(3, 103, "/elsewhere/Dune.mkv");
    px.item(
        4,
        Some(1),
        None,
        1,
        "plex://movie/twin",
        "Twin",
        Some(2000),
        None,
        1_670_000_000,
    );
    px.file(4, 104, "/media/Filme/Twin A/Twin.mkv");
    px.item(
        5,
        Some(1),
        None,
        1,
        "plex://movie/twin",
        "Twin",
        Some(2000),
        None,
        1_670_000_001,
    );
    px.file(5, 105, "/media/Filme/Twin B/Twin.mkv");
    px.item(
        6,
        Some(1),
        None,
        1,
        "plex://movie/double",
        "Double",
        Some(2010),
        None,
        1_660_000_000,
    );
    px.file(6, 106, "/media/Filme/Double/Double 1080p.mkv");
    px.file(6, 107, "/media/Filme/Double/Double 4K.mkv");
    px.item(
        10,
        Some(2),
        None,
        2,
        "plex://show/battle",
        "The Battle for the Money",
        Some(2020),
        Some(1),
        1_650_000_000,
    );
    px.external(903, 10, "tmdb://111");
    px.item(
        11,
        Some(2),
        Some(10),
        3,
        "plex://season/s1",
        "Season 1",
        None,
        Some(1),
        1_650_000_000,
    );
    px.item(
        12,
        Some(2),
        Some(11),
        4,
        "plex://episode/e1",
        "Folge 1",
        None,
        Some(1),
        1_650_000_000,
    );
    px.file(12, 112, "/media/Filme/Battle/Season 1/Battle - S01E01.mkv");
    px.item(
        20,
        Some(3),
        None,
        8,
        "plex://artist/a",
        "Some Band",
        None,
        None,
        0,
    );
    px.collection(950, "Pair", &[1, 2, 999]);
    px.playlist(30, "Evening", &[3, 1]);
    // Owner: Heat watched twice, Alien half way, Dune rated 5 stars, the episode watched.
    px.setting(
        1,
        "plex://movie/heat",
        None,
        None,
        Some(2),
        Some(1_700_100_000),
    );
    px.setting(1, "plex://movie/alien", None, Some(120_000), None, None);
    px.setting(1, "plex://movie/dune", Some(10.0), None, None, None);
    px.setting(
        1,
        "plex://episode/e1",
        None,
        None,
        Some(1),
        Some(1_700_200_000),
    );
    // Anna: Heat once, both rows of "twin" through their shared guid.
    px.setting(
        2,
        "plex://movie/heat",
        None,
        None,
        Some(1),
        Some(1_700_300_000),
    );
    px.setting(2, "plex://movie/twin", None, None, Some(1), None);
    // Ben: the episode half way. An account the table does not know: dropped, counted.
    px.setting(3, "plex://episode/e1", None, Some(30_000), None, None);
    px.setting(99, "plex://movie/heat", None, None, Some(1), None);
    px
}
