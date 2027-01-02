//! How many films and episodes are in 4K, HD and SD, as Swiftly Player's server page asks a Jellyfin: first the route of the
//! plugin JellyTwiggy, then `/Items` with `Is4K` and `IsHd` and `Limit=0`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::{Id, ItemKind, LibraryKind};
use serde_json::{Value, json};

use super::livetv::call;
use super::notice_rights::{Lab, lab};

/// A file of the title with a picture of this size; `None`: nobody has read it yet.
fn file(l: &Lab, item: Id, n: u32, size: Option<(i64, i64)>) {
    let db = l.app.store().unwrap().db().clone();
    db.write_blocking(move |tx| {
        let c = tx.conn();
        let (id, dir) = (Id::from_bytes([n as u8 | 128; 16]), vec![200u8; 16]);
        c.execute("INSERT INTO dir(id,library_id,path,seen_at) SELECT ?1,library_id,'/x',1 FROM item WHERE id=?2 ON CONFLICT DO NOTHING", rusqlite::params![dir, item.as_bytes().to_vec()]).unwrap();
        c.execute("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) VALUES (?1,?2,?3,1,1,'video',?4)", rusqlite::params![id.as_bytes().to_vec(), dir, format!("{n}.mkv"), item.as_bytes().to_vec()]).unwrap();
        let (w, h) = size.unzip();
        c.execute("INSERT INTO media_stream(file_id,idx,kind,width,height) VALUES (?1,0,'video',?2,?3)", rusqlite::params![id.as_bytes().to_vec(), w, h]).unwrap();
        Ok(())
    })
    .unwrap();
}

async fn ask(l: &Lab, url: &str, token: &str) -> (StatusCode, Value) {
    call(&l.app.router, Method::GET, url, Some(token), None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_page_of_the_player_gets_its_counts() {
    let l = lab().await;
    let films = l.library("Films", LibraryKind::Movies);
    let shows = l.library("Shows", LibraryKind::Shows);
    let sizes = [
        Some((3840, 1608)),
        Some((1920, 800)),
        Some((1440, 1080)),
        Some((1280, 720)),
        Some((720, 576)),
        None,
        Some((0, 0)),
    ];
    for (n, size) in sizes.into_iter().enumerate() {
        let i = l.title(films, ItemKind::Movie, &format!("Film {n}"), None, 0);
        file(&l, i, n as u32, size);
    }
    // Two versions of one film are one film, in the better size.
    let both = l.title(films, ItemKind::Movie, "Both", None, 0);
    file(&l, both, 20, Some((3840, 2160)));
    file(&l, both, 21, Some((1920, 1080)));
    let show = l.title(shows, ItemKind::Series, "Show", None, 0);
    let season = l.title(shows, ItemKind::Season, "S1", Some(show), 0);
    let e = l.title(shows, ItemKind::Episode, "E1", Some(season), 0);
    file(&l, e, 30, Some((1920, 1080)));

    let count = async |q: &str| {
        let url = format!(
            "/Items?Recursive=true&IncludeItemTypes=Movie,Episode&IsMissing=false&{q}&Limit=0&EnableTotalRecordCount=true"
        );
        let (st, v) = ask(&l, &url, &l.admin).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["TotalRecordCount"].as_i64().unwrap()
    };
    let got = [
        count("Is4K=true").await,
        count("IsHd=true").await,
        count("IsHd=false").await,
    ];
    let (_, totals) = ask(&l, "/Items/Counts", &l.admin).await;
    let plugin = ask(&l, "/JellyTwiggy/LibraryResolutions", &l.admin).await;
    assert_eq!(got, [2, 5, 1]);
    assert_eq!(
        (&totals["SeriesCount"], &totals["EpisodeCount"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        plugin,
        (
            StatusCode::OK,
            json!({"Movie": {"4K": 2, "1080p": 2, "720p": 1, "SD": 1}, "Episode": {"4K": 0, "1080p": 1, "720p": 0, "SD": 0}})
        )
    );
    let (st, _) = ask(&l, "/JellyTwiggy/LibraryResolutions", &l.session).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    l.app.close();
}

/// Ten thousand films: one pass, and the second look costs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn ten_thousand_titles_are_counted_at_once() {
    let l = lab().await;
    let films = l.library("Films", LibraryKind::Movies);
    let db = l.app.store().unwrap().db().clone();
    db.write_blocking(move |tx| {
        let c = tx.conn();
        let lib = films.as_bytes().to_vec();
        c.execute_batch("CREATE TEMP TABLE n AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x < 10000) SELECT x, CAST(printf('%016d', x) AS BLOB) AS id FROM n").unwrap();
        c.execute("INSERT INTO dir(id,library_id,path,seen_at) VALUES (zeroblob(16),?1,'/x',1)", [&lib]).unwrap();
        c.execute("INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) SELECT id,?1,'movie','k'||x,'k'||x,'F'||x,'f'||x,'high',0,0 FROM n", [&lib]).unwrap();
        c.execute_batch("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) SELECT id,zeroblob(16),x,1,1,'video',id FROM n;
            INSERT INTO media_stream(file_id,idx,kind,width,height) SELECT id,0,'video',1920,1080 FROM n;
            INSERT INTO media_stream(file_id,idx,kind) SELECT n.id,a.x,'audio' FROM n JOIN n a ON a.x < 9;").unwrap();
        Ok(())
    })
    .unwrap();
    for most in [500, 50] {
        let at = std::time::Instant::now();
        let (_, v) = ask(&l, "/JellyTwiggy/LibraryResolutions", &l.admin).await;
        let took = at.elapsed().as_millis();
        println!("{took} ms");
        assert_eq!(v["Movie"]["1080p"], 10_000);
        assert!(took < most, "{took} ms");
    }
    l.app.close();
}
