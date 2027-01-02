#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The Emby/Jellyfin HTTP reader against a fake server: paging, refusals, secrets, and the same
//! import report as the database reader on the same data.
use crate::common;

use common::fake_server::{Data, Fake, Mode, Running, start};
use common::*;
use engine_domain::{UserItemDataRepo, UserRepo};
use engine_import::{Flavor, HttpReader, Options, Report, SourceReader, run, run_source};
use rusqlite::Connection;
use serde_json::{Value, json};

const TOKEN: &str = "s3cret-admin-key";

fn hex(guid_text: &str) -> String {
    guid_text.replace('-', "").to_lowercase()
}

/// Renders the fixture database the way Jellyfin's API would show it.
fn data_from(c: &Connection) -> Data {
    let mut d = Data::default();
    let mut st = c
        .prepare("SELECT Id, Username, MaxParentalRatingScore FROM Users ORDER BY InternalId")
        .unwrap();
    let users: Vec<(String, String, Option<i64>)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (id, name, rating) in users {
        let perm = |k: i64| -> Option<bool> {
            c.query_row(
                "SELECT Value FROM Permissions WHERE UserId=?1 AND Kind=?2",
                rusqlite::params![id, k],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .map(|v| v != 0)
        };
        let folders: Vec<String> = c
            .query_row(
                "SELECT Value FROM Preferences WHERE UserId=?1 AND Kind=5",
                [&id],
                |r| r.get::<_, String>(0),
            )
            .map(|v| v.split(',').map(hex).collect())
            .unwrap_or_default();
        let mut policy = json!({"EnabledFolders": folders, "MaxParentalRating": rating});
        let blocked: Vec<String> = c
            .query_row(
                "SELECT Value FROM Preferences WHERE UserId=?1 AND Kind=10",
                [&id],
                |r| r.get::<_, String>(0),
            )
            .map(|v| v.split('|').map(str::to_owned).collect())
            .unwrap_or_default();
        policy["BlockUnratedItems"] = json!(blocked);
        policy["RemoteClientBitrateLimit"] = json!(
            c.query_row(
                "SELECT RemoteClientBitrateLimit FROM Users WHERE Id=?1",
                [&id],
                |r| r.get::<_, Option<i64>>(0)
            )
            .unwrap()
            .unwrap_or(0)
        );
        for (k, n) in [("IsAdministrator", 0), ("EnableAllFolders", 16)] {
            if let Some(v) = perm(n) {
                policy[k] = json!(v);
            }
        }
        let mut u = json!({"Id": hex(&id), "Name": name, "HasPassword": false, "Policy": policy});
        let has_image: i64 = c
            .query_row(
                "SELECT count(*) FROM ImageInfos WHERE UserId=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        if has_image > 0 {
            u["PrimaryImageTag"] = json!("tag");
        }
        d.users.push(u);
    }
    let mut st = c
        .prepare("SELECT Id, Name FROM BaseItems WHERE Type LIKE '%CollectionFolder'")
        .unwrap();
    for r in st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
    {
        let (id, name) = r.unwrap();
        d.folders.push(json!({"Id": hex(&id), "Name": name}));
    }
    let lib = d.folders[0]["Id"].clone();
    let mut st = c
        .prepare("SELECT Id, Type, Name, ProductionYear, Path, DateCreated, IndexNumber, ParentIndexNumber, SeriesId, ParentId, TopParentId FROM BaseItems WHERE IsVirtualItem=0 ORDER BY rowid")
        .unwrap();
    let rows: Vec<_> = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (id, ty, name, year, path, created, idx, pidx, series, parent, top) in rows {
        let short = ty.rsplit('.').next().unwrap().to_owned();
        if !["Movie", "Series", "Season", "Episode", "Audio"].contains(&short.as_str()) {
            continue;
        }
        let mut pids = serde_json::Map::new();
        let mut st = c
            .prepare("SELECT ProviderId, ProviderValue FROM BaseItemProviders WHERE ItemId=?1")
            .unwrap();
        for p in st
            .query_map([&id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap()
        {
            let (k, v) = p.unwrap();
            pids.insert(k, json!(v));
        }
        let mut uds = serde_json::Map::new();
        let mut st = c.prepare("SELECT UserId, Played, PlayCount, PlaybackPositionTicks, IsFavorite, LastPlayedDate FROM UserData WHERE ItemId=?1").unwrap();
        let rows: Vec<_> = st
            .query_map([&id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (u, played, count, ticks, fav, last) in rows {
            let e = uds.entry(hex(&u)).or_insert_with(|| json!({"Played": false, "PlayCount": 0, "PlaybackPositionTicks": 0, "IsFavorite": false}));
            e["Played"] = json!(e["Played"].as_bool().unwrap() || played != 0);
            e["PlayCount"] = json!(e["PlayCount"].as_i64().unwrap().max(count));
            e["PlaybackPositionTicks"] =
                json!(e["PlaybackPositionTicks"].as_i64().unwrap().max(ticks));
            e["IsFavorite"] = json!(e["IsFavorite"].as_bool().unwrap() || fav != 0);
            if let Some(l) = last
                && e.get("LastPlayedDate")
                    .and_then(Value::as_str)
                    .is_none_or(|p| p < l.as_str())
            {
                e["LastPlayedDate"] = json!(l);
            }
        }
        d.items.push(json!({
            "Id": hex(&id), "Type": short, "Name": name, "ProductionYear": year, "Path": path, "DateCreated": created,
            "IndexNumber": idx, "ParentIndexNumber": pidx, "SeriesId": series.map(|s| hex(&s)), "ParentId": parent.map(|s| hex(&s)),
            "ProviderIds": pids, "_lib": top.map_or(lib.clone(), |t| json!(hex(&t))), "_ud": uds,
        }));
    }
    d
}

fn fake(d: Data, mode: Mode, cap: usize) -> Running {
    start(Fake {
        data: d,
        mode,
        product: "Jellyfin Server",
        token: TOKEN,
        cap,
        hits: Default::default(),
    })
}

fn strip(mut r: Report) -> Report {
    r.skipped_types.clear();
    r.notes.clear();
    r
}

#[test]
fn api_reader_gives_the_same_report_as_the_db_reader() {
    let w1 = world();
    let w2 = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Every Jellyfin item sits in a library; give the fixture's loose items one.
    jf.c.execute("UPDATE BaseItems SET TopParentId = ?1 WHERE TopParentId IS NULL AND Type NOT LIKE '%CollectionFolder'", [guid(900)]).unwrap();
    // The API never gives out hashes: compare on users without a stored password.
    jf.c.execute("UPDATE Users SET Password = NULL", [])
        .unwrap();
    // The API only names the state of titles a person sees; without a rating the child would see none.
    jf.c.execute("DELETE FROM Preferences WHERE Kind = 10", [])
        .unwrap();
    let opts = |dry| Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    };
    let mut data = data_from(&jf.c);
    // The playlist of the fixture (Heat and Dune by id, Alien by path): private, so only its owner sees it.
    data.playlists.push((
        json!({"Id": hex(&guid(777)), "Name": "Friday", "Type": "Playlist", "_private": hex(&guid(1))}),
        vec![hex(&guid(1)), hex(&guid(3)), hex(&guid(2))],
    ));
    let server = fake(data, Mode::Normal, 2);
    for dry in [true, false] {
        let db = run(&w1.store, &jf.path, &opts(dry)).unwrap();
        let api = run_source(
            &w2.store,
            &HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN),
            &opts(dry),
            None,
        )
        .unwrap();
        // The one thing only a running server can do: confirm an old password.
        assert!(!db.users.old_password && api.users.old_password);
        let mut api = api;
        api.users.old_password = false;
        assert_eq!(
            serde_json::to_value(strip(db)).unwrap(),
            serde_json::to_value(strip(api)).unwrap(),
            "dry={dry}"
        );
    }
    // Page cap 2 forced many requests, every one with the header token and none with it in the URL.
    let hits = server.fake.hits.lock().unwrap();
    assert!(
        hits.iter().filter(|h| h.starts_with("/Users/")).count() > 3,
        "{hits:?}"
    );
    assert!(hits.iter().all(|h| !h.contains(TOKEN)));
}

#[test]
fn paging_reads_every_row_even_when_the_server_gives_fewer_than_asked() {
    let mut d = Data::default();
    d.users
        .push(json!({"Id": hex(&guid(1)), "Name": "a", "Policy": {"IsAdministrator": true}}));
    d.folders.push(json!({"Id": "f1", "Name": "Filme"}));
    for n in 0..23 {
        d.items.push(json!({"Id": format!("{}", 1000 + n), "Type": "Movie", "Name": format!("M{n}"), "_lib": "f1", "_ud": {}, "ProviderIds": {"Tmdb": n.to_string()}}));
    }
    let server = fake(d, Mode::Normal, 5);
    let db = HttpReader::new(Flavor::Emby, &server.url, TOKEN)
        .read()
        .unwrap();
    assert_eq!(db.items.len(), 23);
    assert_eq!(db.users.len(), 1);
    assert!(db.users[0].password.is_none());
}

/// Emby answers "Played" on a series and a season too: they bring only the favourite, the episode keeps its mark.
#[test]
fn a_running_emby_brings_the_marks_of_the_episodes_not_of_the_series() {
    let me = hex(&guid(1));
    let ud = |played: bool, favourite: bool| {
        let mut m = serde_json::Map::new();
        m.insert(me.clone(), json!({"PlaybackPositionTicks": 0, "PlayCount": i64::from(played), "IsFavorite": favourite, "Played": played}));
        Value::Object(m)
    };
    let mut d = Data::default();
    d.users
        .push(json!({"Id": me, "Name": "a", "Policy": {"IsAdministrator": true}}));
    d.folders.push(json!({"Id": "f1", "Name": "Filme"}));
    d.items = vec![
        json!({"Id": "10", "Type": "Series", "Name": "The Battle for the Money", "ProductionYear": 2020, "_lib": "f1", "_ud": ud(true, true)}),
        json!({"Id": "11", "Type": "Season", "Name": "Season 1", "IndexNumber": 1, "SeriesId": "10", "ParentId": "10", "_lib": "f1", "_ud": ud(true, false)}),
        json!({"Id": "12", "Type": "Episode", "Name": "Folge 1", "IndexNumber": 1, "ParentIndexNumber": 1, "SeriesId": "10", "ParentId": "11", "_lib": "f1", "_ud": ud(true, false)}),
    ];
    let server = fake(d, Mode::Normal, 5);
    let w = world();
    let reader = HttpReader::new(Flavor::Emby, &server.url, TOKEN);
    let opts = Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: false,
    };
    let r = run_source(&w.store, &reader, &opts, None).unwrap();
    assert_eq!((r.data.played, r.data.favourites), (1, 1));
    let user = UserRepo::by_name(&w.store, "a").unwrap().unwrap().id;
    let of = |part: &str| {
        let key = format!("name:series:thebattleforthemoney:2020{part}");
        UserItemDataRepo::get(&w.store, user, &key).unwrap()
    };
    let series = of("").unwrap();
    assert!(series.is_favorite && !series.played);
    assert!(of(":S1").is_none());
    assert!(of(":S1E1").unwrap().played);
}

#[test]
fn emby_without_premiere_gets_a_clear_message() {
    let server = fake(Data::default(), Mode::Premiere, 10);
    let e = HttpReader::new(Flavor::Emby, &server.url, TOKEN)
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("Emby Premiere"), "{e}");
    assert!(!e.contains(TOKEN));
}

#[test]
fn jellyfin_12_gets_the_full_header() {
    let mut d = Data::default();
    d.users
        .push(json!({"Id": hex(&guid(1)), "Name": "a", "Policy": {}}));
    let server = start(Fake {
        data: d,
        mode: Mode::Normal,
        product: "Jellyfin Server 12",
        token: TOKEN,
        cap: 10,
        hits: Default::default(),
    });
    let read = |f| HttpReader::new(f, &server.url, TOKEN).read();
    assert_eq!(read(Flavor::Jellyfin).unwrap().users.len(), 1);
    assert!(read(Flavor::Emby).is_err());
}

#[test]
fn a_wrong_token_is_named_and_never_echoed() {
    let server = fake(Data::default(), Mode::Normal, 10);
    let e = HttpReader::new(Flavor::Jellyfin, &server.url, "wrong-token-123")
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("refused the token"), "{e}");
    assert!(!e.contains("wrong-token-123"));
    let dbg = format!(
        "{:?}",
        HttpReader::new(Flavor::Jellyfin, &server.url, "wrong-token-123")
    );
    assert!(!dbg.contains("wrong-token-123"));
}

#[test]
fn redirects_are_refused_and_not_followed() {
    let server = fake(Data::default(), Mode::Redirect, 10);
    let e = HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN)
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("redirect"), "{e}");
    let hits = server.fake.hits.lock().unwrap();
    assert!(hits.iter().any(|h| h.starts_with("/Users")));
}

#[test]
fn unsafe_addresses_are_refused_before_any_request() {
    for bad in [
        "http://169.254.169.254/",
        "http://[fd00:ec2::254]/",
        "ftp://host/",
        "http://u:p@127.0.0.1:1/",
        "http://0.0.0.0:8096",
    ] {
        let e = HttpReader::new(Flavor::Jellyfin, bad, TOKEN)
            .read()
            .unwrap_err()
            .to_string();
        assert!(e.contains("server address"), "{bad}: {e}");
    }
}

#[test]
fn probe_tells_emby_from_jellyfin_without_a_token() {
    let mut f = Fake {
        data: Data::default(),
        mode: Mode::Normal,
        product: "",
        token: TOKEN,
        cap: 10,
        hits: Default::default(),
    };
    let p = engine_import::probe_server(&start_url(&mut f)).unwrap();
    assert_eq!(p.flavor, Flavor::Emby);
    assert_eq!(p.version, "9.9.9");
}

fn start_url(f: &mut Fake) -> String {
    let fk = std::mem::replace(
        f,
        Fake {
            data: Data::default(),
            mode: Mode::Normal,
            product: "",
            token: TOKEN,
            cap: 10,
            hits: Default::default(),
        },
    );
    let r = start(fk);
    let url = r.url.clone();
    std::mem::forget(r);
    url
}

#[test]
fn collections_and_playlists_are_read() {
    let mut d = Data {
        emby: true,
        ..Data::default()
    };
    d.users
        .push(json!({"Id": hex(&guid(1)), "Name": "a", "Policy": {}}));
    d.folders.push(json!({"Id": "f1", "Name": "Filme"}));
    d.items
        .push(json!({"Id": "1001", "Type": "Movie", "Name": "A", "_lib": "f1", "_ud": {}}));
    d.items
        .push(json!({"Id": "1002", "Type": "Movie", "Name": "B", "_lib": "f1", "_ud": {}}));
    d.boxsets.push((
        json!({"Id": "9001", "Name": "Pair", "Type": "BoxSet"}),
        vec!["1001".into(), "1002".into()],
    ));
    d.playlists.push((
        json!({"Id": "7001", "Name": "Fav", "Type": "Playlist"}),
        vec!["1002".into()],
    ));
    let server = fake(d, Mode::Normal, 10);
    let db = HttpReader::new(Flavor::Emby, &server.url, TOKEN)
        .read()
        .unwrap();
    assert_eq!(db.collections.len(), 1);
    assert_eq!(db.collections[0].members.len(), 2);
    assert_eq!(db.playlists.len(), 1);
    assert_eq!(db.playlists[0].members.len(), 1);
}

/// Seen on a real Jellyfin 12.4: a public list is shown to everybody, and nothing in the lists names its
/// owner. It must not land with the administrator who happens to come first.
#[test]
fn a_public_playlist_goes_to_the_person_who_made_it() {
    let mut d = Data::default();
    d.users
        .push(json!({"Id": hex(&guid(1)), "Name": "admin", "Policy": {"IsAdministrator": true}}));
    for (n, name) in [(2, "ben"), (3, "anna")] {
        d.users
            .push(json!({"Id": hex(&guid(n)), "Name": name, "Policy": {"IsAdministrator": false}}));
    }
    d.folders
        .push(json!({"Id": hex(&guid(900)), "Name": "Filme"}));
    d.items.push(
        json!({"Id": hex(&guid(10)), "Type": "Movie", "Name": "A", "_lib": hex(&guid(900)), "_ud": {}}),
    );
    for (n, name, owner) in [(701, "Annas Abend", 3), (702, "Chefsache", 1)] {
        d.playlists.push((
            json!({"Id": hex(&guid(n)), "Name": name, "Type": "Playlist", "_owner": hex(&guid(owner))}),
            vec![hex(&guid(10))],
        ));
    }
    let server = fake(d, Mode::Normal, 10);
    let db = HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN)
        .read()
        .unwrap();
    let of = |name: &str| {
        let p = db.playlists.iter().find(|p| p.name == name).unwrap();
        assert_eq!(p.members.len(), 1);
        let owner = db.users.iter().find(|u| Some(u.id) == p.owner).unwrap();
        owner.name.clone()
    };
    assert_eq!(db.playlists.len(), 2);
    assert_eq!(of("Annas Abend"), "anna");
    assert_eq!(of("Chefsache"), "admin");
}

#[test]
fn jellyfin_10_11_marks_normal_items_with_an_all_zero_owner() {
    // Found by the lab run: a real 10.11 database has OwnerId = 00000000-... on every normal item.
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    jf.c.execute(
        "UPDATE BaseItems SET OwnerId = '00000000-0000-0000-0000-000000000000'",
        [],
    )
    .unwrap();
    let r = run(
        &w.store,
        &jf.path,
        &Options {
            path_maps: vec![("/media".into(), "/data".into())],
            dry_run: true,
        },
    )
    .unwrap();
    assert_eq!(r.items["movie"].total, 4);
    // An item owned by another item (an extra, e.g. a trailer) stays out.
    jf.c.execute(
        "UPDATE BaseItems SET OwnerId = ?1 WHERE Id = ?2",
        [guid(1), guid(3)],
    )
    .unwrap();
    let r = run(
        &w.store,
        &jf.path,
        &Options {
            path_maps: vec![],
            dry_run: true,
        },
    )
    .unwrap();
    assert_eq!(r.items["movie"].total, 3);
}

/// IMP-4: the unified request reaches Jellyfin and Emby over their API; a second run changes nothing.
#[test]
fn unified_request_runs_jellyfin_and_emby_api() {
    use engine_import::{Mode as ImportMode, Request, Source, run_request};
    for (source, product) in [(Source::Jellyfin, "Jellyfin Server"), (Source::Emby, "")] {
        let w = world();
        let dir = tempfile::tempdir().unwrap();
        let jf = jellyfin(dir.path());
        jf.c.execute("UPDATE BaseItems SET TopParentId = ?1 WHERE TopParentId IS NULL AND Type NOT LIKE '%CollectionFolder'", [guid(900)]).unwrap();
        jf.c.execute("UPDATE Users SET Password = NULL", [])
            .unwrap();
        let server = start(Fake {
            data: data_from(&jf.c),
            mode: Mode::Normal,
            product,
            token: TOKEN,
            cap: 5,
            hits: Default::default(),
        });
        let req = |dry| Request {
            source,
            mode: ImportMode::Api,
            location: server.url.clone(),
            token: Some(TOKEN.into()),
            path_maps: vec![("/media".into(), "/data".into())],
            dry_run: dry,
            images_dir: None,
            favourites_from_ratings: false,
        };
        let dry = run_request(&w.store, &req(true), None).unwrap();
        assert!(dry.users.in_jellyfin > 0, "{source:?}");
        assert_eq!(dry.users.created, dry.users.in_jellyfin);
        let first = run_request(&w.store, &req(false), None).unwrap();
        assert_eq!(first.users.created, dry.users.created, "{source:?}");
        let second = run_request(&w.store, &req(false), None).unwrap();
        assert_eq!(second.users.created, 0, "{source:?}");
        assert_eq!(second.users.existing, first.users.created, "{source:?}");
        // A key is needed; Emby has no file mode.
        let mut no_key = req(true);
        no_key.token = None;
        assert!(run_request(&w.store, &no_key, None).is_err());
        let mut file = req(true);
        file.mode = ImportMode::File;
        if source == Source::Emby {
            assert!(run_request(&w.store, &file, None).is_err());
        }
    }
}

/// The server counts more titles than it gives: what is there comes over, and the report says so.
#[test]
fn a_list_that_ends_early_is_in_the_report() {
    for (withheld, lists) in [(0, None), (3, Some(json!(1)))] {
        let mut d = Data::default();
        d.users
            .push(json!({"Id": hex(&guid(1)), "Name": "a", "Policy": {"IsAdministrator": true}}));
        d.folders.push(json!({"Id": "f1", "Name": "Filme"}));
        d.items
            .push(json!({"Id": "1001", "Type": "Movie", "Name": "A", "_lib": "f1", "_ud": {}}));
        d.withheld.insert("f1".into(), withheld);
        let server = fake(d, Mode::Normal, 10);
        let reader = HttpReader::new(Flavor::Emby, &server.url, TOKEN);
        let opts = Options {
            path_maps: vec![],
            dry_run: true,
        };
        let r = run_source(&world().store, &reader, &opts, None).unwrap();
        let r = serde_json::to_value(r).unwrap();
        assert_eq!(r.get("short_lists"), lists.as_ref());
    }
}

/// Films of a library with one administrator.
fn films(n: usize, most: Option<usize>) -> Data {
    let lib = "22222222222242228222222222222222";
    Data {
        users: vec![json!({"Id": "11111111111141118111111111111111", "Name": "Boss", "Policy": {"IsAdministrator": true}})],
        folders: vec![json!({"Id": lib, "Name": "Films", "CollectionType": "movies"})],
        items: (1..=n)
            .map(|i| json!({"Id": format!("{i:032x}"), "Name": format!("Film {i}"), "Type": "Movie", "Path": format!("/media/Film {i}.mkv"), "_lib": lib, "_ud": {}}))
            .collect(),
        most,
        ..Data::default()
    }
}

#[test]
fn a_page_that_is_too_much_for_the_server_is_asked_again_smaller() {
    let server = fake(films(170, Some(130)), Mode::Normal, 1000);
    let db = HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN)
        .read()
        .unwrap();
    assert_eq!(db.items.len(), 170, "every film once");
    assert_eq!(db.short_lists, 0);
}

#[test]
fn a_server_that_fails_every_page_is_named_with_its_answer() {
    let server = fake(films(170, Some(1)), Mode::Normal, 1000);
    let e = HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN)
        .read()
        .unwrap_err();
    assert!(e.to_string().contains("status 500"), "{e}");
}

#[test]
fn a_server_that_is_not_there_is_named_so() {
    let gone = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let e = HttpReader::new(Flavor::Jellyfin, format!("http://{gone}"), TOKEN)
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("can not be reached"), "{e}");
    assert!(!e.contains(TOKEN) && !e.contains(&gone.to_string()), "{e}");
}
