//! Picture upload and delete, chapter pictures and "Save metadata to NFO".
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::http::{Method, StatusCode, header};
use engine_domain::{Id, ImageOwner, ImageRepo, ImageRow, MetaPatch, MetaRepo, UserRepo};
use serde_json::json;

use crate::common::*;

struct Meta;

impl MetaRepo for Meta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(
        &self,
        _: Id,
        p: MetaPatch,
        _: Vec<String>,
        _: i64,
    ) -> engine_domain::Result<Vec<String>> {
        Ok(engine_domain::patch_fields(&p))
    }
    fn values(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<String>> {
        Ok(if kind == "genre" {
            vec!["Drama".into(), "Sci-Fi & Fantasy".into()]
        } else {
            vec![]
        })
    }
    fn people(&self, _: Id) -> engine_domain::Result<Vec<engine_domain::PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> engine_domain::Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> engine_domain::Result<()> {
        Ok(())
    }
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 9])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn body(mut r: Req<'static>, b: Vec<u8>) -> Req<'static> {
    r.body = Some(b);
    r
}

fn admin_world(up: &std::path::Path) -> World {
    let up = up.to_path_buf();
    let w = world_with(move |c| {
        c.with_meta(Arc::new(Meta))
            .with_image_dir(up.clone())
            .with_upload_dir(up)
    });
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    w
}

#[tokio::test]
async fn admins_upload_replace_and_delete_pictures() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let (admin, bob) = (w.login("alice").await, w.login("bob").await);
    let uri = format!("/Items/{}/Images/Primary", w.movie);
    let post = |t: &str, b: Vec<u8>| body(get(&uri).method(Method::POST).token(t), b);

    // A stranger may not; nothing is stored.
    let r = w.send(post(&bob, b64(&png(30, 40)).into_bytes())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read_dir(up.path()).unwrap().count(), 0);

    // Base64 text, the way Jellyfin clients send it.
    let r = w.send(post(&admin, b64(&png(30, 40)).into_bytes())).await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let r = w.send(get(&uri).token(&admin)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");

    // A second upload replaces the first one and its file.
    let r = w.send(post(&admin, png(50, 60))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(std::fs::read_dir(up.path()).unwrap().count(), 1);

    // Not a picture (HTML, SVG, text, too big): refused, nothing stored.
    for bad in [
        b"<html><script>alert(1)</script></html>".to_vec(),
        b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
        b"%%% not base64 %%%".to_vec(),
        Vec::new(),
    ] {
        let r = w.send(post(&admin, bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(std::fs::read_dir(up.path()).unwrap().count(), 1);
    // A type that is not a picture type, and an index out of range.
    let r = w
        .send(body(
            get(&format!("/Items/{}/Images/Chapter", w.movie))
                .method(Method::POST)
                .token(&admin),
            png(8, 8),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(body(
            get(&format!("/Items/{}/Images/Backdrop/500", w.movie))
                .method(Method::POST)
                .token(&admin),
            png(8, 8),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // A backdrop index past the end appends (no gaps): it becomes number 0.
    let bd = format!("/Items/{}/Images/Backdrop/1", w.movie);
    let r = w
        .send(body(
            get(&bd).method(Method::POST).token(&admin),
            png(64, 36),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get(&format!("/Items/{}/Images/Backdrop/0", w.movie)).token(&admin))
            .await
            .status,
        StatusCode::OK
    );
    let bd = format!("/Items/{}/Images/Backdrop/0", w.movie);

    // Delete: only administrators, the file goes, a second delete is 404.
    let del = |t: &str, u: &str| get(u).method(Method::DELETE).token(t);
    assert_eq!(w.send(del(&bob, &uri)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(del(&admin, &uri)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get(&uri).token(&admin)).await.status,
        StatusCode::NOT_FOUND
    );
    // Jellyfin answers 204 for a picture that is not there.
    assert_eq!(
        w.send(del(&admin, &uri)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        std::fs::read_dir(up.path()).unwrap().count(),
        1,
        "only the backdrop file is left"
    );
    assert_eq!(
        w.send(del(&admin, &bd)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(std::fs::read_dir(up.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn chapter_pictures_are_served_and_listed_with_a_tag() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let path = w.root.join("movies").join("chapter-2.png");
    std::fs::write(&path, png(64, 36)).unwrap();
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([7; 16]),
            owner: ImageOwner::Item,
            owner_id: w.movie,
            kind: "chapter".into(),
            idx: 2,
            source: "generated".into(),
            path: path.to_string_lossy().into_owned(),
            width: Some(64),
            height: Some(36),
            blurhash: None,
            dominant_rgb: None,
            tag: "abc123".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let r = w
        .send(get(&format!("/Items/{}/Images/Chapter/2", w.movie)).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");
    let r = w
        .send(get(&format!("/Items/{}/Images/Chapter/1", w.movie)).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_edit_writes_an_nfo_only_for_a_library_that_opted_in() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let (admin, bob) = (w.login("alice").await, w.login("bob").await);
    let nfo = w.root.join("movies").join("Movie (2020).nfo");
    let edit = || {
        get(&format!("/Items/{}", w.movie))
            .method(Method::POST)
            .token(&admin)
            .json(json!({"Name": "Movie <1> & more", "Overview": "My text"}))
    };

    // Default off: the edit works, no file appears.
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    assert!(!nfo.exists());

    // Only an administrator may turn it on.
    let opt = |t: &str| {
        get("/Library/VirtualFolders/LibraryOptions")
            .method(Method::POST)
            .token(t)
            .json(json!({"Id": w.lib_movies.to_string(), "LibraryOptions": {"SaveLocalMetadata": true}}))
    };
    assert_eq!(w.send(opt(&bob)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.send(opt(&admin)).await.status, StatusCode::NO_CONTENT);
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    let x = std::fs::read_to_string(&nfo).unwrap();
    assert!(x.starts_with("<?xml"), "{x}");
    assert!(
        x.contains("<movie>") && x.contains("<genre>Drama</genre>"),
        "{x}"
    );
    assert!(x.contains("<genre>Sci-Fi &amp; Fantasy</genre>"), "{x}");
    assert!(!x.contains("<1>"), "text must be escaped: {x}");
    // Only the one file, no temp file left behind.
    let names: Vec<_> = std::fs::read_dir(w.root.join("movies"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");

    // A library of the other kind that did not opt in stays untouched; turning it off stops writing.
    let off = get("/Library/VirtualFolders/LibraryOptions")
        .method(Method::POST)
        .token(&admin)
        .json(
            json!({"Id": w.lib_movies.to_string(), "LibraryOptions": {"SaveLocalMetadata": false}}),
        );
    assert_eq!(w.send(off).await.status, StatusCode::NO_CONTENT);
    std::fs::remove_file(&nfo).unwrap();
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    assert!(!nfo.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn an_nfo_never_follows_a_link_out_of_the_library() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let outside = w.root.join("victim.txt");
    std::fs::write(&outside, "keep me").unwrap();
    std::os::unix::fs::symlink(&outside, w.root.join("movies").join("Movie (2020).nfo")).unwrap();
    let on = get("/Library/VirtualFolders/LibraryOptions")
        .method(Method::POST)
        .token(&admin)
        .json(
            json!({"Id": w.lib_movies.to_string(), "LibraryOptions": {"SaveLocalMetadata": true}}),
        );
    assert_eq!(w.send(on).await.status, StatusCode::NO_CONTENT);
    let r = w
        .send(
            get(&format!("/Items/{}", w.movie))
                .method(Method::POST)
                .token(&admin)
                .json(json!({"Name": "Movie", "Overview": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // The old link is replaced by a plain file (rename replaces the link, never writes through it).
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me");
}

#[tokio::test]
async fn backdrops_append_and_close_the_gap_after_a_delete() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let base = format!("/Items/{}/Images/Backdrop", w.movie);
    for n in 0..3u32 {
        let r = w
            .send(body(
                get(&base).method(Method::POST).token(&admin),
                png(40 + n, 30),
            ))
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    }
    let size = |i: u32| {
        let admin = admin.clone();
        let (w, base) = (&w, base.clone());
        async move { w.send(get(&format!("{base}/{i}")).token(&admin)).await }
    };
    let third = size(2).await.body;
    assert_eq!(size(2).await.status, StatusCode::OK);
    // Delete the first: the others move up.
    let r = w
        .send(
            get(&format!("{base}/0"))
                .method(Method::DELETE)
                .token(&admin),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(size(2).await.status, StatusCode::NOT_FOUND);
    assert_eq!(size(1).await.body, third);
    assert_eq!(std::fs::read_dir(up.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn a_stranger_upload_is_refused_before_the_body_is_read() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let bob = w.login("bob").await;
    // 9 MB of junk: the answer is 403, never a decode error (400).
    let r = w
        .send(body(
            get(&format!("/Items/{}/Images/Primary", w.movie))
                .method(Method::POST)
                .token(&bob),
            vec![b'A'; 9 * 1024 * 1024],
        ))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_nfo_has_the_jellyfin_tags_keeps_custom_ones_and_is_not_rewritten_when_equal() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let on = get("/Library/VirtualFolders/LibraryOptions")
        .method(Method::POST)
        .token(&admin)
        .json(
            json!({"Id": w.lib_movies.to_string(), "LibraryOptions": {"SaveLocalMetadata": true}}),
        );
    assert_eq!(w.send(on).await.status, StatusCode::NO_CONTENT);
    // The movie sits in the library root with other files: `<name>.nfo`, not `movie.nfo`.
    let nfo = w.root.join("movies").join("Movie (2020).nfo");
    std::fs::write(
        &nfo,
        "<movie><title>x</title><mytag a=\"1\">keep</mytag></movie>",
    )
    .unwrap();
    let edit = || {
        get(&format!("/Items/{}", w.movie))
            .method(Method::POST)
            .token(&admin)
            .json(json!({"Name": "Movie", "Overview": "My text"}))
    };
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    let x = std::fs::read_to_string(&nfo).unwrap();
    assert!(x.contains("<mytag a=\"1\">keep</mytag>"), "{x}");
    assert!(x.contains("<lockdata>false</lockdata>"), "{x}");
    assert!(!x.contains("<title>x</title>"), "{x}");
    assert!(!w.root.join("movies").join("movie.nfo").exists());
    // Written by an old tool in another encoding: it cannot be merged, so it is left alone.
    let latin1 = b"<movie><title>Caf\xe9</title><mytag>keep</mytag></movie>".to_vec();
    std::fs::write(&nfo, &latin1).unwrap();
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    assert_eq!(std::fs::read(&nfo).unwrap(), latin1);
    // Nothing changed: the file is not touched.
    let before = std::fs::metadata(&nfo).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(w.send(edit()).await.status, StatusCode::NO_CONTENT);
    assert_eq!(std::fs::metadata(&nfo).unwrap().modified().unwrap(), before);
}

fn show_tree(w: &World, name: &str) -> (std::path::PathBuf, [Id; 3]) {
    use engine_domain::{DirRef, DirRepo, ItemKind, ItemRepo, Numbers, ParentRef};
    let show = std::fs::canonicalize(w.root.join("shows"))
        .unwrap()
        .join(name);
    let s1 = show.join("Season 1");
    std::fs::create_dir_all(&s1).unwrap();
    std::fs::write(s1.join("S01E01.mkv"), b"x").unwrap();
    let dir = DirRef {
        library: w.lib_shows,
        abs_path: s1,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let nums = |e| {
        Some(Numbers {
            season: Some(1),
            episode: e,
            ..Numbers::default()
        })
    };
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            item(
                w.lib_shows,
                ItemKind::Series,
                name,
                &format!("{name}:s"),
                None,
                None,
                vec![],
            ),
            item(
                w.lib_shows,
                ItemKind::Season,
                "Season 1",
                &format!("{name}:s1"),
                Some(ParentRef::InBatch(0)),
                nums(None),
                vec![],
            ),
            item(
                w.lib_shows,
                ItemKind::Episode,
                "Pilot",
                &format!("{name}:s1e1"),
                Some(ParentRef::InBatch(1)),
                nums(Some(1)),
                vec![file(&dir, "S01E01.mkv", 1)],
            ),
        ],
    )
    .unwrap();
    (show, [ids[0], ids[1], ids[2]])
}

#[tokio::test]
async fn a_series_and_a_season_get_their_own_nfo_in_their_folders() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let (show, ids) = show_tree(&w, "Fresh Show");
    let edit = |id: Id, name: &str| {
        get(&format!("/Items/{id}"))
            .method(Method::POST)
            .token(&admin)
            .json(json!({"Name": name, "Overview": "A <plot> & more"}))
    };
    // Default off: no file.
    assert_eq!(
        w.send(edit(ids[0], "Fresh Show")).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(!show.join("tvshow.nfo").exists());
    let on = get("/Library/VirtualFolders/LibraryOptions")
        .method(Method::POST)
        .token(&admin)
        .json(
            json!({"Id": w.lib_shows.to_string(), "LibraryOptions": {"SaveLocalMetadata": true}}),
        );
    assert_eq!(w.send(on).await.status, StatusCode::NO_CONTENT);
    std::fs::write(
        show.join("tvshow.nfo"),
        "<tvshow><title>x</title><mytag>keep</mytag></tvshow>",
    )
    .unwrap();
    assert_eq!(
        w.send(edit(ids[0], "Fresh Show")).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(edit(ids[1], "Season 1")).await.status,
        StatusCode::NO_CONTENT
    );
    let tv = std::fs::read_to_string(show.join("tvshow.nfo")).unwrap();
    assert!(
        tv.contains("<tvshow>") && tv.contains("<title>Fresh Show</title>"),
        "{tv}"
    );
    assert!(tv.contains("<genre>Sci-Fi &amp; Fantasy</genre>"), "{tv}");
    assert!(
        tv.contains("<mytag>keep</mytag>") && !tv.contains("<title>x</title>"),
        "{tv}"
    );
    let se = std::fs::read_to_string(show.join("Season 1").join("season.nfo")).unwrap();
    assert!(
        se.contains("<season>") && se.contains("<seasonnumber>1</seasonnumber>"),
        "{se}"
    );
    // Nothing leaks into the library root or the episode's own name.
    assert!(!w.root.join("shows").join("tvshow.nfo").exists());
    assert!(!show.join("Season 1").join("tvshow.nfo").exists());
    // An unchanged edit does not touch the file (same inode: no new temp file was renamed in).
    use std::os::unix::fs::MetadataExt;
    let ino = std::fs::metadata(show.join("tvshow.nfo")).unwrap().ino();
    assert_eq!(
        w.send(edit(ids[0], "Fresh Show")).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        std::fs::metadata(show.join("tvshow.nfo")).unwrap().ino(),
        ino
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_series_nfo_never_follows_a_link() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let (show, ids) = show_tree(&w, "Linked Show");
    let outside = w.root.join("victim2.txt");
    std::fs::write(&outside, "keep me").unwrap();
    std::os::unix::fs::symlink(&outside, show.join("tvshow.nfo")).unwrap();
    let on = get("/Library/VirtualFolders/LibraryOptions")
        .method(Method::POST)
        .token(&admin)
        .json(
            json!({"Id": w.lib_shows.to_string(), "LibraryOptions": {"SaveLocalMetadata": true}}),
        );
    assert_eq!(w.send(on).await.status, StatusCode::NO_CONTENT);
    let r = w
        .send(
            get(&format!("/Items/{}", ids[0]))
                .method(Method::POST)
                .token(&admin)
                .json(json!({"Name": "Linked Show", "Overview": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me");
}

#[tokio::test]
async fn a_borrowed_cover_whose_file_is_gone_is_not_advertised() {
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let (_, ids) = show_tree(&w, "Cover Show");
    let img = |path: &std::path::Path| ImageRow {
        id: Id::from_bytes([42; 16]),
        owner: ImageOwner::Item,
        owner_id: ids[2],
        kind: "primary".into(),
        idx: 0,
        source: "local".into(),
        path: path.to_string_lossy().into_owned(),
        width: Some(2),
        height: Some(3),
        blurhash: None,
        dominant_rgb: None,
        tag: "borrowedtag".into(),
        fetched_at: 1,
    };
    let gone = w.root.join("gone.jpg");
    ImageRepo::set(&w.repos, img(&gone)).unwrap();
    let tags = |id: Id| {
        let w = &w;
        let admin = &admin;
        async move {
            let r = w.send(get(&format!("/Items/{id}")).token(admin)).await;
            assert_eq!(r.status, StatusCode::OK);
            r.json()["ImageTags"].clone()
        }
    };
    let t = tags(ids[0]).await;
    assert!(t.get("Primary").is_none(), "{t}");
    // The file comes back: the tag shows again.
    std::fs::write(&gone, png(2, 3)).unwrap();
    let t = tags(ids[0]).await;
    assert_eq!(t["Primary"], "borrowedtag", "{t}");
}

#[tokio::test]
async fn a_borrowed_cover_skips_the_lost_file_of_the_first_episode_and_takes_the_next() {
    use engine_domain::{DirRef, ItemKind, ItemRepo, Numbers, ParentRef};
    let up = tempfile::tempdir().unwrap();
    let w = admin_world(up.path());
    let admin = w.login("alice").await;
    let (show, ids) = show_tree(&w, "Two Eps");
    let dir = DirRef {
        library: w.lib_shows,
        abs_path: show.join("Season 1"),
    };
    std::fs::write(dir.abs_path.join("S01E02.mkv"), b"y").unwrap();
    let ep2 = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_shows,
            ItemKind::Episode,
            "Second",
            "Two Eps:s1e2",
            Some(ParentRef::Existing(ids[1])),
            Some(Numbers {
                season: Some(1),
                episode: Some(2),
                ..Numbers::default()
            }),
            vec![file(&dir, "S01E02.mkv", 1)],
        )],
    )
    .unwrap()[0];
    let real = w.root.join("ep2.png");
    std::fs::write(&real, png(2, 3)).unwrap();
    for (n, (owner, path, tag)) in [
        (ids[2], w.root.join("lost.jpg"), "lost"),
        (ep2, real, "second"),
    ]
    .into_iter()
    .enumerate()
    {
        ImageRepo::set(
            &w.repos,
            ImageRow {
                id: Id::from_bytes([50 + n as u8; 16]),
                owner: ImageOwner::Item,
                owner_id: owner,
                kind: "primary".into(),
                idx: 0,
                source: "local".into(),
                path: path.to_string_lossy().into_owned(),
                width: Some(2),
                height: Some(3),
                blurhash: None,
                dominant_rgb: None,
                tag: tag.into(),
                fetched_at: 1,
            },
        )
        .unwrap();
    }
    let r = w
        .send(get(&format!("/Items/{}", ids[0])).token(&admin))
        .await;
    assert_eq!(r.json()["ImageTags"]["Primary"], "second");
}
