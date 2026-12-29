//! The databases of four real Jellyfin servers (10.8.13, 10.10.7, 10.11.0, 12) with what each of them
//! showed a child under 30 different limits, in lists and on the pages of the titles
//! (`tests/fixtures/lab_rules.json`, recorded 22 Dec 2026 with made-up files). Whatever such a server
//! hid is hidden here.

use std::collections::BTreeMap;

use super::*;

const OLD_USERS: &str = "
CREATE TABLE Users (Id TEXT NOT NULL PRIMARY KEY, Username TEXT NOT NULL, Password TEXT NULL,
  MaxParentalAgeRating INTEGER NULL, InternalId INTEGER NOT NULL);
CREATE TABLE Permissions (Kind INTEGER NOT NULL, UserId TEXT NOT NULL, Value INTEGER NOT NULL);
CREATE TABLE Preferences (Kind INTEGER NOT NULL, UserId TEXT NOT NULL, Value TEXT NOT NULL);";
const OLD_ITEMS: &str = "
CREATE TABLE TypedBaseItems (guid GUID, type TEXT, Name TEXT, ProductionYear INT, Path TEXT, DateCreated DATETIME,
  IndexNumber INT, ParentIndexNumber INT, ParentId GUID, SeriesId GUID, TopParentId TEXT, IsVirtualItem BIT,
  UserDataKey TEXT, ProviderIds TEXT, data BLOB, OwnerId TEXT, ExtraType TEXT, OfficialRating TEXT, CustomRating TEXT,
  InheritedParentalRatingValue INT, Tags TEXT, PrimaryVersionId TEXT);
CREATE TABLE ItemValues (ItemId GUID, Type INT, Value TEXT, CleanValue TEXT);
CREATE TABLE UserDatas (key nvarchar, userId INT, rating float, played bit, playCount int, isFavorite bit,
  playbackPositionTicks bigint, lastPlayedDate datetime);";
const NEW_ITEMS: &str = "
ALTER TABLE BaseItems ADD COLUMN PrimaryVersionId TEXT;
CREATE TABLE ItemValues (ItemValueId TEXT, Type INT, Value TEXT, CleanValue TEXT);
CREATE TABLE ItemValuesMap (ItemId TEXT, ItemValueId TEXT);";

const KINDS: [(&str, &str, LibraryKind, ItemKind); 7] = [
    ("Filme", "movies", LibraryKind::Movies, ItemKind::Movie),
    ("Geheim", "movies", LibraryKind::Movies, ItemKind::Movie),
    ("Clips", "musicvideos", LibraryKind::Videos, ItemKind::Video),
    ("Heim", "homevideos", LibraryKind::Photos, ItemKind::Video),
    ("Buch", "books", LibraryKind::Books, ItemKind::Book),
    ("Musik", "music", LibraryKind::Music, ItemKind::Track),
    ("Serien", "tvshows", LibraryKind::Shows, ItemKind::Episode),
];

fn bytes(hex: &str) -> Vec<u8> {
    let at = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
    (0..hex.len() / 2).map(|i| at(i * 2)).collect()
}

/// The recorded rows as the database they came from, with one account per limit.
fn rebuilt(dir: &Path, server: &Value, host: &Host) -> PathBuf {
    let old = server["rows"][0].get("guid").is_some();
    let place = |p: &str| match p.strip_prefix("/media/") {
        Some(rest) => host.text(rest),
        None => p.to_owned(),
    };
    let users = if old {
        let c = Connection::open(dir.join("jellyfin.db")).unwrap();
        c.execute_batch(OLD_USERS).unwrap();
        c
    } else {
        let jf = jf_with_ratings(dir);
        jf.c.execute_batch(NEW_ITEMS).unwrap();
        jf.c
    };
    let items = old.then(|| {
        let c = Connection::open(dir.join("library.db")).unwrap();
        c.execute_batch(OLD_ITEMS).unwrap();
        c
    });
    let items = items.as_ref().unwrap_or(&users);
    let rows = server["rows"].as_array().unwrap();
    let id_of = |r: &Value| r.get("guid").or(r.get("Id")).unwrap().clone();
    for r in rows {
        let text = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_owned);
        let ty = text("type").or(text("Type")).unwrap();
        let path = place(&text("Path").unwrap());
        let lib = KINDS.iter().find(|k| Some(k.0) == r["Name"].as_str());
        // Only the parts the reader needs of what the row says about its folders.
        let data = lib.filter(|_| ty.ends_with("CollectionFolder")).map(|k| {
            let root = format!("/media/{}", k.0);
            let folder = rows.iter().find(|r| r["Path"] == root.as_str()).unwrap();
            let id = id_of(folder).as_str().unwrap().to_owned();
            // The database keeps it in .NET order, the text beside it does not.
            let id = r_text(folder, "TopParentId").unwrap_or(id);
            json!({"CollectionType": k.1, "PhysicalLocationsList": [host.text(k.0)],
                "PhysicalFolderIds": [id]})
            .to_string()
        });
        let score = r
            .get("InheritedParentalRatingValue")
            .and_then(Value::as_i64);
        if old {
            let blob = |k: &str| text(k).map(|t| bytes(&t));
            items
                .execute(
                    "INSERT INTO TypedBaseItems(guid, type, Name, Path, ParentId, TopParentId, IsVirtualItem, OwnerId, \
                     ExtraType, OfficialRating, InheritedParentalRatingValue, Tags, PrimaryVersionId, data) \
                     VALUES (?1,?2,?3,?4,?5,?6,0,?7,?8,?9,?10,?11,?12,?13)",
                    params![blob("guid"), ty, text("Name"), path, blob("ParentId"), text("TopParentId"),
                        text("OwnerId"), text("ExtraType"), text("OfficialRating"), score, text("Tags"),
                        text("PrimaryVersionId"), data.map(String::into_bytes)],
                )
                .unwrap();
        } else {
            let sub = r
                .get("InheritedParentalRatingSubValue")
                .and_then(Value::as_i64);
            items
                .execute(
                    "INSERT INTO BaseItems(Id, Type, Name, Path, ParentId, TopParentId, OwnerId, ExtraType, \
                     OfficialRating, InheritedParentalRatingValue, InheritedParentalRatingSubValue, Tags, \
                     PrimaryVersionId, Data) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                    params![text("Id"), ty, text("Name"), path, text("ParentId"), text("TopParentId"),
                        text("OwnerId"), r.get("ExtraType").and_then(Value::as_i64), text("OfficialRating"),
                        score, sub, text("Tags"), text("PrimaryVersionId"), data],
                )
                .unwrap();
        }
    }
    for (n, v) in (1..).zip(server["values"].as_array().unwrap()) {
        let (item, ty, tag) = (v[0].as_str().unwrap(), v[1].as_i64(), v[2].as_str());
        if old {
            let sql = "INSERT INTO ItemValues VALUES (?1, ?2, ?3, ?3)";
            items.execute(sql, params![bytes(item), ty, tag]).unwrap();
        } else {
            let sql = "INSERT INTO ItemValues VALUES (?1, ?2, ?3, ?3)";
            items.execute(sql, params![guid(n), ty, tag]).unwrap();
            let sql = "INSERT INTO ItemValuesMap VALUES (?1, ?2)";
            items.execute(sql, params![item, guid(n)]).unwrap();
        }
    }
    let column = if old {
        "INSERT INTO Users(Id, Username, InternalId, MaxParentalAgeRating) VALUES (?1, ?2, ?3, ?4)"
    } else {
        "INSERT INTO Users(Id, Username, InternalId, MaxParentalRatingScore) VALUES (?1, ?2, ?3, ?4)"
    };
    for (n, (name, case)) in (500..).zip(server["cases"].as_object().unwrap()) {
        let set = &case["set"];
        let max = set["MaxParentalRating"].as_i64();
        users
            .execute(column, params![guid(n), name, n, max])
            .unwrap();
        if let Some(sub) = set["MaxParentalSubRating"].as_i64() {
            let sql = "UPDATE Users SET MaxParentalRatingSubScore = ?2 WHERE Id = ?1";
            users.execute(sql, params![guid(n), sub]).unwrap();
        }
        let all = "INSERT INTO Permissions(Kind, UserId, Value) VALUES (0, ?1, 0), (16, ?1, 1)";
        users.execute(all, [guid(n)]).unwrap();
        for (kind, key) in [
            (0, "BlockedTags"),
            (12, "AllowedTags"),
            (10, "BlockUnratedItems"),
        ] {
            for t in set[key].as_array().into_iter().flatten() {
                let sql = "INSERT INTO Preferences(Kind, UserId, Value) VALUES (?1, ?2, ?3)";
                users
                    .execute(sql, params![kind, guid(n), t.as_str()])
                    .unwrap();
            }
        }
    }
    dir.join("jellyfin.db")
}

fn r_text(r: &Value, k: &str) -> Option<String> {
    r.get(k).and_then(Value::as_str).map(str::to_owned)
}

#[test]
fn what_four_real_servers_hid_is_hidden_here() {
    let lab: Value =
        serde_json::from_str(include_str!("../../../../fixtures/lab_rules.json")).unwrap();
    let names: Vec<&str> = KINDS.iter().map(|k| k.0).collect();
    let (mut bad, mut lost) = (Vec::new(), BTreeMap::<String, Vec<String>>::new());
    for (version, server) in lab.as_object().unwrap() {
        let host = Host::new(&names);
        let store = Store::new();
        let mut here: Vec<(String, String)> = Vec::new();
        for (folder, _, kind, item) in KINDS {
            let l = auto(&store, &host, folder, kind);
            let root = format!("/media/{folder}/");
            let rows = server["rows"].as_array().unwrap().iter();
            let files: Vec<&str> = rows
                .filter_map(|r| r["Path"].as_str()?.strip_prefix(&root))
                .filter(|p| Path::new(p).extension().is_some())
                .collect();
            assert!(!files.is_empty(), "{version} {folder}");
            there(&store, &l, item, &files);
            for f in files {
                let stem = Path::new(f).file_stem().unwrap().to_string_lossy();
                here.push((stem.into_owned(), format!("{root}{f}")));
            }
        }
        // As the metadata job left it: some of the ratings are known here, the others are not.
        read_through(&store);
        let dir = tempfile::tempdir().unwrap();
        let db = rebuilt(dir.path(), server, &host);
        run(&store, &db, &opts()).unwrap();
        for (who, case) in server["cases"].as_object().unwrap() {
            let hid = texts(&case["hidden"]);
            for (title, path) in &here {
                let here = sees(&store, who, title);
                match (here, hid.contains(&path.as_str())) {
                    // 10.11.0 forgot tags of a library in its lists, but opened the title; 10.10 and
                    // 12 show it everywhere.
                    (true, true)
                        if (version.as_str(), who.as_str()) == ("10.11.0", "only geheim") =>
                    {
                        assert_eq!(title, "Drin");
                    }
                    (true, true) => bad.push(format!("{version} | {who} | {title}")),
                    (false, false) => lost
                        .entry(format!("{version} | {who}"))
                        .or_default()
                        .push(title.clone()),
                    _ => {}
                }
            }
        }
    }
    println!("lost {lost:#?}");
    assert!(bad.is_empty(), "opened:\n{}", bad.join("\n"));
}

fn texts(v: &Value) -> Vec<&str> {
    let all = v.as_array().unwrap().iter();
    all.filter_map(Value::as_str).collect()
}
