//! `FakeRepos` as `SyncRepo`: rev bumps per write method (meta-test) and delta == full list.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use engine_domain::*;
use engine_testkit::FakeRepos;

fn new_lib(r: &FakeRepos, name: &str, root: &str) -> Library {
    LibraryRepo::create(
        r,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: vec![PathBuf::from(root)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn new_user(r: &FakeRepos, name: &str, policy: Policy) -> User {
    UserRepo::create(
        r,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy,
            now: 1,
        },
    )
    .unwrap()
}

fn movie(library: Id, title: &str, content: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
        content_key: content.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![FileUpsert {
            dir: DirRef {
                library,
                abs_path: PathBuf::from("/m/a"),
            },
            name: format!("{title}.mkv"),
            size: 1,
            mtime_ns: 1,
            created_ms: None,
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 0,
            media: None,
            existing_file: None,
        }],
    }
}

struct Ctx {
    r: FakeRepos,
    lib: Library,
    item: Id,
    file: Id,
    user: User,
}

fn ctx() -> Ctx {
    let r = FakeRepos::new();
    let lib = new_lib(&r, "Movies", "/m");
    let user = new_user(&r, "u", Policy::default());
    let ids = ItemRepo::upsert_batch(&r, vec![movie(lib.id, "A", "ck-a")]).unwrap();
    let file = r.all_files()[0].id;
    Ctx {
        r,
        lib,
        item: ids[0],
        file,
        user,
    }
}

type Write = fn(&Ctx);

fn image(c: &Ctx, owner: ImageOwner) -> ImageRow {
    ImageRow {
        id: Id::from_bytes([9; 16]),
        owner,
        owner_id: c.item,
        kind: "primary".into(),
        idx: 0,
        source: "local".into(),
        path: "p.jpg".into(),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: "t".into(),
        fetched_at: 1,
    }
}

#[test]
fn every_synced_write_method_raises_rev() {
    let table: Vec<(&str, Write)> = vec![
        ("LibraryRepo::create", |c| {
            new_lib(&c.r, "Other", "/o");
        }),
        ("LibraryRepo::update_roots", |c| {
            LibraryRepo::update_roots(&c.r, c.lib.id, vec![PathBuf::from("/m2")]).unwrap();
        }),
        ("LibraryRepo::change_roots", |c| {
            let ch = vec![RootChange {
                old: Some(PathBuf::from("/m")),
                new: PathBuf::from("/m3"),
            }];
            LibraryRepo::change_roots(&c.r, c.lib.id, ch, 5).unwrap();
        }),
        ("LibraryRepo::set_state", |c| {
            LibraryRepo::set_state(&c.r, c.lib.id, &ScanState::Idle).unwrap();
        }),
        ("LibraryRepo::set_last_scan", |c| {
            LibraryRepo::set_last_scan(&c.r, c.lib.id, 9).unwrap()
        }),
        ("LibraryRepo::set_kind", |c| {
            LibraryRepo::set_kind(&c.r, c.lib.id, engine_domain::LibraryKind::Mixed).unwrap()
        }),
        ("LibraryRepo::delete", |c| {
            LibraryRepo::delete(&c.r, c.lib.id).unwrap()
        }),
        ("FileRepo::set_probe", |c| {
            FileRepo::set_probe(&c.r, c.file, Tier1Info::default()).unwrap();
        }),
        ("FileRepo::mark_missing", |c| {
            FileRepo::mark_missing(&c.r, c.file, 5).unwrap()
        }),
        ("FileRepo::mark_unreadable", |c| {
            FileRepo::mark_unreadable(&c.r, c.file, 5).unwrap()
        }),
        ("FileRepo::delete", |c| {
            FileRepo::delete(&c.r, c.file).unwrap()
        }),
        ("ItemRepo::upsert_batch", |c| {
            ItemRepo::upsert_batch(&c.r, vec![movie(c.lib.id, "B", "ck-b")]).unwrap();
        }),
        ("ItemRepo::set_content_key", |c| {
            ItemRepo::set_content_key(&c.r, c.item, "ck-new").unwrap();
        }),
        ("ItemRepo::mark_missing", |c| {
            ItemRepo::mark_missing(&c.r, &[c.item], 5).unwrap()
        }),
        ("ItemRepo::purge_missing_before", |c| {
            ItemRepo::mark_missing(&c.r, &[c.item], 5).unwrap();
            assert_eq!(ItemRepo::purge_missing_before(&c.r, 10).unwrap(), 1);
        }),
        ("ItemRepo::add_redirect", |c| {
            ItemRepo::add_redirect(&c.r, c.item, Id::from_bytes([7; 16]), "merge", 1).unwrap();
        }),
        ("UserItemDataRepo::set", |c| {
            UserItemDataRepo::set(&c.r, UserItemData::new(c.user.id, "ck-a", 1)).unwrap();
        }),
        ("ImageRepo::set", |c| {
            ImageRepo::set(&c.r, image(c, ImageOwner::Item)).unwrap()
        }),
        ("ImageRepo::delete_for_owner", |c| {
            ImageRepo::delete_for_owner(&c.r, ImageOwner::Item, c.item).unwrap();
        }),
        ("ProviderRefRepo::set", |c| {
            ProviderRefRepo::set(
                &c.r,
                ProviderRef {
                    item_id: c.item,
                    provider: Provider::Tmdb,
                    external_id: "1".into(),
                    confidence: None,
                    fetched_at: 1,
                },
            )
            .unwrap();
        }),
    ];
    for (name, write) in table {
        let c = ctx();
        let before = c.r.current_rev();
        write(&c);
        assert!(c.r.current_rev() > before, "{name} did not raise rev");
    }
}

#[test]
fn unsynced_writes_leave_rev_alone_and_policy_bumps_the_epoch() {
    let c = ctx();
    let before = c.r.current_rev();
    SettingRepo::set(&c.r, "k", serde_json::json!(1), 1).unwrap();
    UserRepo::set_password_hash(&c.r, c.user.id, Some("h".into())).unwrap();
    assert_eq!(c.r.current_rev(), before);
    let e0 = c.r.position(c.user.id).unwrap().epoch;
    UserRepo::set_policy(&c.r, c.user.id, Policy::default()).unwrap();
    assert_eq!(c.r.position(c.user.id).unwrap().epoch, e0 + 1);
}

#[test]
fn expired_cursors() {
    let c = ctx();
    let pos = c.r.position(c.user.id).unwrap();
    assert!(
        c.r.changes(c.user.id, Some(pos), 10)
            .unwrap()
            .changes
            .is_empty()
    );
    UserRepo::set_policy(&c.r, c.user.id, Policy::default()).unwrap();
    assert_eq!(
        c.r.changes(c.user.id, Some(pos), 10),
        Err(EngineError::CursorExpired)
    );
    let pos = c.r.position(c.user.id).unwrap();
    c.r.new_generation();
    assert_eq!(
        c.r.changes(c.user.id, Some(pos), 10),
        Err(EngineError::CursorExpired)
    );
    let pos = c.r.position(c.user.id).unwrap();
    c.r.expire_tombstones();
    ItemRepo::mark_missing(&c.r, &[c.item], 1).unwrap();
    // pos.seq == horizon: still valid; an older one is not.
    assert!(c.r.changes(c.user.id, Some(pos), 10).is_ok());
    let old = SyncPos {
        seq: pos.seq - 1,
        ..pos
    };
    assert_eq!(
        c.r.changes(c.user.id, Some(old), 10),
        Err(EngineError::CursorExpired)
    );
}

#[derive(Default)]
struct Client {
    libs: BTreeMap<Id, Library>,
    items: BTreeMap<Id, ItemRow>,
    data: BTreeMap<Id, UserItemData>,
    pos: Option<SyncPos>,
}

impl Client {
    fn apply(&mut self, change: SyncChange) {
        match change {
            SyncChange::Library(l) => {
                self.libs.insert(l.id, l);
            }
            SyncChange::LibraryRemoved { id } => {
                self.libs.remove(&id);
                let gone: Vec<Id> = self
                    .items
                    .values()
                    .filter(|i| i.library_id == id)
                    .map(|i| i.id)
                    .collect();
                for g in gone {
                    self.items.remove(&g);
                    self.data.remove(&g);
                }
            }
            SyncChange::Item(i) => {
                self.items.insert(i.id, i);
            }
            SyncChange::ItemRemoved { id, .. } => {
                self.items.remove(&id);
                self.data.remove(&id);
            }
            SyncChange::UserData { item, data } => {
                self.data.insert(item, data);
            }
            _ => unreachable!("new variant"),
        }
    }

    fn sync(&mut self, r: &FakeRepos, user: Id, limit: u32) {
        loop {
            match r.changes(user, self.pos, limit) {
                Err(EngineError::CursorExpired) => {
                    *self = Client::default();
                }
                Ok(b) => {
                    for c in b.changes {
                        self.apply(c);
                    }
                    self.pos = Some(b.next);
                    if !b.has_more {
                        return;
                    }
                }
                Err(e) => panic!("{e}"),
            }
        }
    }
}

fn full(r: &FakeRepos, user: &User) -> (Vec<Library>, Vec<ItemRow>, Vec<(Id, UserItemData)>) {
    let libs: Vec<Library> = LibraryRepo::list(r)
        .unwrap()
        .into_iter()
        .filter(|l| user.policy.can_see_library(l.id))
        .collect();
    let items: Vec<ItemRow> = r
        .all_items()
        .into_iter()
        .filter(|i| i.missing_since.is_none() && user.policy.can_see(i))
        .collect();
    let mut data = Vec::new();
    for i in &items {
        if let Some(d) = UserItemDataRepo::get(r, user.id, &i.content_key).unwrap() {
            data.push((i.id, d));
        }
    }
    (libs, items, data)
}

#[test]
fn client_after_deltas_equals_full_list() {
    for seed in 1..=40u64 {
        let r = FakeRepos::new();
        let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = move |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % n
        };
        let l1 = new_lib(&r, "L1", "/m");
        let l2 = new_lib(&r, "L2", "/n");
        let policy = Policy {
            parental_rating: Some("PG-13".into()),
            ..Policy::default()
        };
        let user = new_user(&r, "u", policy);
        // Keys stay unique per item: moving user data away from a second item that keeps the old
        // key has no removal signal in the M0b contract (reported to the orchestrator).
        let mut client = Client::default();
        let mut ids: Vec<Id> = Vec::new();
        let ratings = [
            None,
            Some("G"),
            Some("PG"),
            Some("R"),
            Some("FSK 12"),
            Some("junk"),
        ];
        for step in 0..60u32 {
            let lib = if next(2) == 0 { l1.id } else { l2.id };
            match next(9) {
                0 | 1 => {
                    let t = format!("t{step}");
                    let mut up = movie(lib, &t, &format!("ck{step}"));
                    up.files[0].dir.abs_path =
                        PathBuf::from(if lib == l1.id { "/m/a" } else { "/n/a" });
                    if let Ok(v) = ItemRepo::upsert_batch(&r, vec![up]) {
                        ids.extend(v);
                    }
                }
                2 if !ids.is_empty() => {
                    let id = ids[next(ids.len() as u64) as usize];
                    let rating = ratings[next(ratings.len() as u64) as usize];
                    let _ = r.set_official_rating(id, rating);
                }
                3 if !ids.is_empty() => {
                    let id = ids[next(ids.len() as u64) as usize];
                    let _ = ItemRepo::mark_missing(&r, &[id], i64::from(step));
                }
                4 => {
                    ItemRepo::purge_missing_before(&r, 1_000).unwrap();
                }
                5 => {
                    let mut d =
                        UserItemData::new(user.id, format!("ck{}", next(u64::from(step) + 1)), 1);
                    d.play_count = step;
                    UserItemDataRepo::set(&r, d).unwrap();
                }
                6 if !ids.is_empty() => {
                    let id = ids[next(ids.len() as u64) as usize];
                    let _ = ItemRepo::set_content_key(&r, id, &format!("moved{step}"));
                }
                7 if next(4) == 0 => {
                    let p = Policy {
                        parental_rating: Some(["G", "PG-13", "R"][next(3) as usize].into()),
                        enable_all_folders: next(2) == 0,
                        enabled_folders: vec![l1.id],
                        ..Policy::default()
                    };
                    UserRepo::set_policy(&r, user.id, p).unwrap();
                }
                8 if next(6) == 0 => {
                    let _ = LibraryRepo::delete(&r, l2.id);
                }
                _ => {}
            }
            if next(3) == 0 {
                client.sync(&r, user.id, (next(5) + 1) as u32);
                let u = UserRepo::get(&r, user.id).unwrap().unwrap();
                let (libs, items, data) = full(&r, &u);
                assert_eq!(
                    client.libs.values().cloned().collect::<Vec<_>>(),
                    libs,
                    "seed {seed} step {step}"
                );
                assert_eq!(
                    client.items.values().cloned().collect::<Vec<_>>(),
                    items,
                    "seed {seed} step {step}"
                );
                assert_eq!(
                    client.data.clone().into_iter().collect::<Vec<_>>(),
                    data,
                    "seed {seed} step {step}"
                );
            }
        }
    }
}
