//! How much memory the move of a big library takes: 5,000 films, 60,000 episodes, 5 people, one of
//! them with an age limit. A binary of its own, because it counts every byte that is allocated.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use engine_db::{DbOptions, Store};
use engine_domain::{
    DirRef, FileKind, FileUpsert, Id, ItemKind, ItemRepo, ItemUpsert, Library, LibraryKind,
    LibraryRepo, NewLibrary, Numbers, ParentRef, Provider, Result, UnratedItem,
};
use engine_import::{
    Options, SourceReader, SrcData, SrcDb, SrcFile, SrcItem, SrcKind, SrcLibrary, SrcMark, SrcUser,
    run_source,
};
use peak_alloc::PeakAlloc;

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

const FILMS: u32 = 5_000;
const SERIES: u32 = 600;
const SEASONS: u32 = 5;
const EPISODES: u32 = 20;
const MB: usize = 1 << 20;

fn id(n: u32) -> Id {
    Id::from_hex(&format!("{n:08x}000040008000000000000000")).unwrap()
}

fn library(store: &Store, name: &str, kind: LibraryKind) -> Library {
    let new = NewLibrary {
        name: name.into(),
        kind,
        roots: vec![PathBuf::from(format!("/media/{name}"))],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    };
    LibraryRepo::create(store, new).unwrap()
}

fn row(lib: &Library, kind: ItemKind, title: String, parent: Option<ParentRef>) -> ItemUpsert {
    ItemUpsert {
        library: lib.id,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind}:{title}"),
        content_key: format!("name:{kind}:{title}"),
        sort_title: title.to_lowercase(),
        title,
        original_title: None,
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: engine_domain::Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn file(lib: &Library, path: &str) -> FileUpsert {
    let path = PathBuf::from(path);
    FileUpsert {
        dir: DirRef {
            library: lib.id,
            abs_path: path.parent().unwrap().to_path_buf(),
        },
        name: path.file_name().unwrap().to_str().unwrap().into(),
        size: 10,
        mtime_ns: 5,
        created_ms: Some(1),
        inode: None,
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    }
}

fn film(n: u32) -> String {
    format!("/media/Movies/Film Number {n} (1995)/Film Number {n} (1995) Bluray-1080p.mkv")
}

fn episode(s: u32, t: u32, e: u32) -> String {
    format!(
        "/media/Shows/Show Number {s} (2001)/Season {t:02}/Show Number {s} - S{t:02}E{e:02} - The Episode {e} WEBDL-1080p.mkv"
    )
}

/// What a scan left behind.
fn fill(store: &Store) {
    let movies = library(store, "Movies", LibraryKind::Movies);
    let shows = library(store, "Shows", LibraryKind::Shows);
    let films: Vec<_> = (0..FILMS)
        .map(|n| {
            let mut r = row(&movies, ItemKind::Movie, format!("Film Number {n}"), None);
            r.year = Some(1995);
            r.files = vec![file(&movies, &film(n))];
            r
        })
        .collect();
    ItemRepo::upsert_batch(store, films).unwrap();
    for s in 0..SERIES {
        let name = format!("Show Number {s}");
        let mut rows = vec![row(&shows, ItemKind::Series, name.clone(), None)];
        for t in 1..=SEASONS {
            let season = rows.len();
            let mut r = row(
                &shows,
                ItemKind::Season,
                format!("{name} Season {t}"),
                Some(ParentRef::InBatch(0)),
            );
            r.numbers = Some(Numbers {
                season: Some(t),
                ..Numbers::default()
            });
            rows.push(r);
            for e in 1..=EPISODES {
                let mut r = row(
                    &shows,
                    ItemKind::Episode,
                    format!("{name} S{t}E{e}"),
                    Some(ParentRef::InBatch(season)),
                );
                r.numbers = Some(Numbers {
                    season: Some(t),
                    episode: Some(e),
                    ..Numbers::default()
                });
                r.files = vec![file(&shows, &episode(s, t, e))];
                rows.push(r);
            }
        }
        ItemRepo::upsert_batch(store, rows).unwrap();
    }
    for l in [&movies, &shows] {
        let dir = DirRef {
            library: l.id,
            abs_path: l.roots[0].clone(),
        };
        engine_domain::DirRepo::upsert(store, &dir, None, 1, 1, 0, 1).unwrap();
        LibraryRepo::set_last_scan(store, l.id, 1).unwrap();
        let stats = Default::default();
        LibraryRepo::set_state(store, l.id, &engine_domain::ScanState::Done { stats }).unwrap();
    }
}

fn person(n: u32, name: &str, age: Option<i64>) -> SrcUser {
    SrcUser {
        id: id(n),
        name: name.into(),
        password: None,
        max_rating: age,
        rating_label: None,
        block_unrated: vec![],
        unrated_by_list: false,
        remote_bitrate_limit: None,
        perms: HashMap::from([(0, n == 1), (16, true)]),
        folders: vec![],
        blocked_folders: vec![],
        has_avatar: false,
        avatar_path: None,
        rights: Default::default(),
    }
}

/// The old server, as the reader over the network hands it over.
struct Old;

impl SourceReader for Old {
    fn name(&self) -> &'static str {
        "jellyfin-api"
    }

    fn read(&self) -> Result<SrcDb> {
        let mut db = SrcDb {
            unique_ids: true,
            server_id: Some("old".into()),
            complete: true,
            ..SrcDb::default()
        };
        db.users = vec![
            person(1, "anna", None),
            person(2, "ben", None),
            person(3, "cleo", None),
            person(4, "dora", None),
            person(5, "kid", Some(12)),
        ];
        let libs = [
            (10, "Movies", LibraryKind::Movies),
            (11, "Shows", LibraryKind::Shows),
        ];
        for (n, name, kind) in libs {
            db.folders.insert(id(n), name.into());
            db.libraries.push(SrcLibrary {
                id: id(n),
                name: name.into(),
                kind,
                roots: vec![format!("/media/{name}")],
                language: None,
                country: None,
                enabled: true,
                options: Default::default(),
                settings_known: true,
            });
        }
        let ages = ["FSK-0", "FSK-6", "FSK-12", "FSK-16", "FSK-18"];
        let mut seen: HashSet<Id> = HashSet::new();
        let mut add = |i: SrcItem, age: Option<usize>, db: &mut SrcDb| {
            if let Some(a) = age {
                let mark = SrcMark {
                    rating: Some(ages[a].into()),
                    ..SrcMark::default()
                };
                if let Some(path) = &i.path
                    && i.kind.has_file()
                {
                    db.files.push(SrcFile {
                        id: Some(i.id),
                        path: path.clone(),
                        kind: if i.kind == SrcKind::Movie {
                            ItemKind::Movie
                        } else {
                            ItemKind::Episode
                        },
                        group: if i.kind == SrcKind::Movie {
                            UnratedItem::Movie
                        } else {
                            UnratedItem::Series
                        },
                        top_parent: i.top_parent,
                        parent: i.parent_id,
                        of: None,
                        mark: mark.clone(),
                    });
                }
                db.marks.insert(i.id, mark);
            }
            if age.is_none_or(|a| a < 3) {
                seen.insert(i.id);
            }
            db.items.push(i);
        };
        let item = |n: u32, kind, name: String, top: u32| SrcItem {
            id: id(n),
            kind,
            name,
            year: None,
            path: None,
            created_ms: Some(1_600_000_000_000 + i64::from(n)),
            index: None,
            parent_index: None,
            series_id: None,
            parent_id: None,
            top_parent: Some(id(top)),
            providers: vec![],
        };
        for n in 0..FILMS {
            let mut i = item(
                1_000_000 + n,
                SrcKind::Movie,
                format!("Film Number {n}"),
                10,
            );
            i.year = Some(1995);
            i.path = Some(film(n));
            i.providers = vec![
                (Provider::Tmdb, format!("{}", 500_000 + n)),
                (Provider::Imdb, format!("tt{n:07}")),
            ];
            add(i, Some(n as usize % 5), &mut db);
        }
        let mut n = 2_000_000;
        for s in 0..SERIES {
            let series = n;
            let mut i = item(n, SrcKind::Series, format!("Show Number {s}"), 11);
            i.path = Some(format!("/media/Shows/Show Number {s} (2001)"));
            i.providers = vec![(Provider::Tvdb, format!("{}", 70_000 + s))];
            let age = Some(s as usize % 5);
            add(i, age, &mut db);
            for t in 1..=SEASONS {
                n += 1;
                let season = n;
                let mut i = item(n, SrcKind::Season, format!("Season {t}"), 11);
                i.index = Some(t.try_into().unwrap());
                i.series_id = Some(id(series));
                i.parent_id = Some(id(series));
                add(i, age, &mut db);
                for e in 1..=EPISODES {
                    n += 1;
                    let mut i = item(n, SrcKind::Episode, format!("The Episode {e}"), 11);
                    i.index = Some(e.try_into().unwrap());
                    i.parent_index = Some(t.try_into().unwrap());
                    i.series_id = Some(id(series));
                    i.parent_id = Some(id(season));
                    i.path = Some(episode(s, t, e));
                    i.providers = vec![(Provider::Tvdb, format!("{}", 3_000_000 + n))];
                    add(i, age, &mut db);
                }
            }
            n += 1;
        }
        db.seen_by.insert(id(5), seen);
        for u in 1..=5 {
            for i in db.items.iter().filter(|i| i.kind.has_file()) {
                db.data.push(SrcData {
                    user: id(u),
                    item: i.id,
                    played: true,
                    play_count: 1,
                    position_ms: 0,
                    favourite: false,
                    last_played_ms: Some(1_650_000_000_000),
                    rating: None,
                });
            }
        }
        Ok(db)
    }
}

/// Anonymous memory of this process, SQLite's own included.
fn anonymous_mb() -> usize {
    let all = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let line = all.lines().find(|l| l.starts_with("Anonymous:"));
    line.and_then(|l| l.split_whitespace().nth(1)?.parse::<usize>().ok())
        .unwrap_or(0)
        / 1024
}

/// The most a step may hold at once: 325,000 rows of what people watched, all titles of both servers
/// and the plan took 526 MB on 30.12.2026.
const PEAK_MB: usize = 650;
/// The most that may stay behind: the report, and what the database keeps open.
const KEPT_MB: usize = 20;

fn step<T>(name: &str, f: impl FnOnce() -> T) -> T {
    let before = MEMORY.current_usage();
    MEMORY.reset_peak_usage();
    let t = Instant::now();
    let out = f();
    let peak = (MEMORY.peak_usage() - before) / MB;
    let kept = MEMORY.current_usage().saturating_sub(before) / MB;
    println!(
        "{name}: peak {peak} MB, kept {kept} MB, anonymous now {} MB, {:.1} s",
        anonymous_mb(),
        t.elapsed().as_secs_f32()
    );
    assert!(peak <= PEAK_MB, "{name} held {peak} MB at once");
    assert!(kept <= KEPT_MB, "{name} left {kept} MB behind");
    out
}

#[test]
fn the_move_of_a_big_library_stays_small() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("engine.db"), DbOptions::default()).unwrap();
    fill(&store);
    let run = |dry_run| {
        let opts = Options {
            path_maps: vec![],
            dry_run,
        };
        run_source(&store, &Old, &opts, None).unwrap()
    };
    step("preview", || run(true));
    let report = step("import", || run(false));
    // Everything was found, or the numbers above say nothing.
    assert_eq!(report.unmatched_total, 0);
    assert_eq!(
        report.data.created,
        5 * u64::from(FILMS + SERIES * SEASONS * EPISODES)
    );
    step("again", || run(false));
}
