//! Probes of an independent check against the source of Radarr 7.1.2.11103 and Sonarr 4.0.20.3014. A red test is a break.
//! `g1`: Sonarr reads a number without a season as one of season 1 (`Parser.ParsePath`), whatever folder it lies in, and keeps the
//! subtitle with that file. `g2`: called deleted while a version lies there. `g3`: a file replaced unseen. `g9`: controls.

use swiftly_naming::{LibraryKind, NamingContext, RelPath, parse_video};

use super::*;

fn put(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

/// A show in the library and in Sonarr with one episode file for each season; as in `pruefer_f`.
fn show_of(r: &Rig, files: &[(u32, &str)]) -> (Disk, Id, Vec<String>) {
    let d = Disk::new(r);
    drop(d.show(r, &[]));
    let show = show_id(r);
    let mut paths = Vec::new();
    for &(n, path) in files {
        let s = d.item(r, "season", &format!("show-{n}"), Some(show), json!({}));
        let e = d.item(r, "episode", &format!("show-{n}-1"), Some(s), json!({}));
        sql(r, move |c| {
            let q = "INSERT INTO season(item_id,number) VALUES (?1,?2)";
            c.execute(q, rusqlite::params![raw(s), n]).unwrap();
            let q = "INSERT INTO episode(item_id,number,season_number) VALUES (?1,1,?2)";
            c.execute(q, rusqlite::params![raw(e), n]).unwrap();
        });
        paths.push(d.file(r, e, path, 1920));
    }
    let l: Vec<(u32, &str)> = files
        .iter()
        .zip(&paths)
        .map(|((n, _), p)| (*n, p.as_str()))
        .collect();
    let mut w = r.world.lock().unwrap();
    show_in(&mut w, &l);
    for s in w.series.values_mut() {
        s["path"] = json!(d.root.join("Show"));
    }
    drop(w);
    (d, show, paths)
}

/// Season 1 goes, everything is ticked that can be. Sonarr keeps `more` with the file of S01E01 and takes it along. `other` is the
/// video of the other season, which nobody chose.
async fn season_1_leaves(other: (u32, &str), more: &str) {
    let r = rig();
    let one = "Show/Season 1/Show - S01E01.mkv";
    let (d, show, paths) = show_of(&r, &[(1, one), other]);
    let more = d.root.join(more);
    put(&more);
    let (first, along) = (paths[0].clone(), more.clone());
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        if p == first {
            let _ = std::fs::remove_file(&along);
        }
    }));
    let p = look(&r, show).await;
    let of = |n: u32| {
        let part = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
        let l = part.list.iter().map(|x| (x.path.clone(), x.needs_tick));
        (part.possible, l.collect::<Vec<_>>())
    };
    let lists = format!("season 1: {:?}; the other: {:?}", of(1), of(other.0));
    let done = delete_ticked(&r, show, |x| x.season == Some(1)).await;
    assert!(there(&paths[1]), "the video of the other season stays");
    let gone = done.as_ref().map(|x| x.gone.clone());
    let named = of(1).1.iter().any(|(path, _)| more.ends_with(path));
    assert!(
        more.exists() || named,
        "lost and never named. {lists}; gone: {gone:?}"
    );
}

/// The usual name of an anime release, not renamed (Sonarr renames nothing unless told to), with a subtitle of Bazarr beside it.
#[tokio::test]
async fn g1a_the_subtitles_of_season_2_of_an_anime_go_with_season_1() {
    let video = "Show/Season 2/[SubsPlease] Show S2 - 01 (1080p) [ABCD1234].mkv";
    let read = parse_video(
        &RelPath::new(video),
        &NamingContext::new(LibraryKind::Shows),
    );
    assert_eq!((read.season, read.episode), (Some(2), Some(1)));
    let sub = "Show/Season 2/[SubsPlease] Show S2 - 01 (1080p) [ABCD1234].de.srt";
    season_1_leaves((2, video), sub).await;
}

#[tokio::test]
async fn g1b_the_same_with_a_bare_number() {
    let video = "Show/Season 2/Show - 01.mkv";
    let read = parse_video(
        &RelPath::new(video),
        &NamingContext::new(LibraryKind::Shows),
    );
    assert_eq!((read.season, read.episode), (Some(2), Some(1)));
    season_1_leaves((2, video), "Show/Season 2/Show - 01.de.srt").await;
}

#[tokio::test]
async fn g1c_the_same_in_the_folder_of_the_specials() {
    season_1_leaves(
        (0, "Show/Specials/Show - 01.mkv"),
        "Show/Specials/Show - 01.de.srt",
    )
    .await;
}

/// `Staffel` is no folder of a season to Sonarr: it reads `Staffel 2 01 - Titel`.
#[tokio::test]
async fn g1d_the_same_in_a_german_folder() {
    season_1_leaves(
        (2, "Show/Staffel 2/01 - Titel.mkv"),
        "Show/Staffel 2/01 - Titel.de.srt",
    )
    .await;
}

/// `E01` without a season is a mini series to Sonarr, always season 1.
#[tokio::test]
async fn g1e_the_same_with_an_episode_without_a_season() {
    season_1_leaves(
        (2, "Show/Season 2/Show E01.mkv"),
        "Show/Season 2/Show E01.de.srt",
    )
    .await;
}

/// Not of the video by its name: the other way out of `concerns`.
#[tokio::test]
async fn g1f_own_notes_beside_season_2() {
    season_1_leaves(
        (2, "Show/Season 2/Show - 01.mkv"),
        "Show/Season 2/Show - 01 Notizen.txt",
    )
    .await;
}

/// A number written as a word.
#[tokio::test]
async fn g1g_part_one_is_an_episode_of_season_1() {
    season_1_leaves(
        (2, "Show/Season 2/Show - S02E01.mkv"),
        "Show/Season 2/Making of Part One - Notizen.txt",
    )
    .await;
}

/// The library reads another cut as a film of its own, because its name has more words than the one of the folder.
#[tokio::test]
async fn g2a_another_cut_the_library_took_for_another_film() {
    let r = rig();
    let (d, film, full) = plain_film(&r);
    let cut = "Film (1999)/Film Workprint.mkv";
    let read = parse_video(&RelPath::new(cut), &NamingContext::new(LibraryKind::Movies));
    let alone = d.item(&r, "movie", "film workprint", None, json!({}));
    let more = d.file(&r, alone, cut, 1280);
    let p = look(&r, film).await;
    let done = delete_ticked(&r, film, |_| true).await.unwrap();
    assert!(!there(&full) && there(&more));
    assert!(
        !done.done,
        "called done; read as {:?} {:?}; stays before: {:?}; after: {:?}",
        read.title, read.year, p.parts[0].stays, done.stays
    );
}

/// An episode of the season at the top of the show, not scanned yet, whose name says no season.
#[tokio::test]
async fn g2b_an_episode_without_a_season_at_the_top_of_the_show() {
    let r = rig();
    let (d, show, _) = show_of(&r, &[(1, "Show/Season 1/Show - S01E01.mkv")]);
    put(&d.root.join("Show/Show - 01 (2160p).mkv"));
    let p = look(&r, show).await;
    let done = delete_ticked(&r, show, |_| true).await.unwrap();
    assert!(
        !done.done || !done.stays.is_empty() || !p.parts[0].stays.is_empty(),
        "called done, and the file is named nowhere: {done:?}"
    );
}

/// Another text of the same length and time in place of the confirmed one, as `cp -p` and `rsync -t` write it.
#[tokio::test]
async fn g3_a_file_replaced_by_one_of_the_same_length_and_time() {
    let r = rig();
    let (d, film, full) = plain_film(&r);
    let sub = d.root.join("Film (1999)/Film.de.srt");
    std::fs::write(&sub, "old").unwrap();
    let at = std::fs::metadata(&sub).unwrap().modified().unwrap();
    let p = look(&r, film).await;
    let ids: Vec<String> = p.parts.iter().map(|x| x.id.clone()).collect();
    let fresh = d.root.join("Film (1999)/new.tmp");
    std::fs::write(&fresh, "new").unwrap();
    let f = std::fs::File::options().write(true).open(&fresh).unwrap();
    f.set_modified(at).unwrap();
    std::fs::rename(&fresh, &sub).unwrap();
    let files = everything(&p, &ids);
    let done = r
        .svc
        .delete_title(&r.admin, film, &p.fingerprint, &ids, &files, &no_limits())
        .await;
    assert!(there(&full), "it went on: {done:?}");
}

/// Forged, foreign and repeated ids, and two people at once.
#[tokio::test]
async fn g9a_ids_of_somebody_else_and_two_at_once() {
    let r = rig();
    let files = [
        (1, "Show/Season 1/Show - S01E01.mkv"),
        (2, "Show/Season 2/Show - S02E01.mkv"),
    ];
    let (_d, show, paths) = show_of(&r, &files);
    let p = look(&r, show).await;
    let part = |n| p.parts.iter().find(|x| x.season == Some(n)).unwrap();
    let ids = vec![part(1).id.clone()];
    let mine = everything(&p, &ids);
    let send = |files: Vec<String>| {
        let (svc, admin, seen, ids) = (&r.svc, &r.admin, &p.fingerprint, &ids);
        async move {
            svc.delete_title(admin, show, seen, ids, &files, &no_limits())
                .await
        }
    };
    let theirs = part(2).list[0].id.clone();
    for more in [theirs, "0".repeat(24), String::new()] {
        let mut l = mine.clone();
        l.push(more);
        assert!(send(l).await.is_err());
    }
    assert!(send(Vec::new()).await.is_err());
    assert!(there(&paths[0]) && there(&paths[1]) && r.changes().is_empty());
    let twice = [mine.clone(), mine.clone()].concat();
    let (a, b) = tokio::join!(send(twice), send(mine));
    assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
    assert!(!there(&paths[0]) && there(&paths[1]));
}

/// Something new beside the second episode while the first goes; spelled in two signs and in capitals.
#[tokio::test]
async fn g9b_a_file_that_comes_between_two_files() {
    let r = rig();
    let files = [
        (1, "Show/Season 1/Show - S01E01.mkv"),
        (2, "Show/Season 2/Show - S02E01.mkv"),
    ];
    let (d, show, paths) = show_of(&r, &files);
    let new = d.root.join("Show/Season 2/SHOW - S02E01.Gru\u{308}n.SRT");
    let come = new.clone();
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        put(&come);
    }));
    let done = delete_ticked(&r, show, |_| true).await.unwrap();
    assert!(!done.done && new.exists(), "{done:?}");
    assert!(!there(&paths[0]) && there(&paths[1]), "{done:?}");
}
