//! The list of files a delete takes along: nothing goes that the preview did not name and the person did not confirm.

use super::*;

fn put(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

/// The film with these files beside it. Radarr takes all of `takes` along.
fn film_and(r: &Rig, beside: &[&str], takes: &[&str]) -> (Disk, Id, String) {
    let (d, film, path) = plain_film(r);
    let dir = d.root.join("Film (1999)");
    beside.iter().for_each(|n| put(&dir.join(n)));
    takes_along(r, takes.iter().map(|n| dir.join(n)).collect());
    (d, film, path)
}

fn takes_along(r: &Rig, files: Vec<std::path::PathBuf>) {
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        for f in &files {
            let _ = std::fs::remove_file(f);
        }
    }));
}

fn ids(p: &TitlePreview, pick: impl Fn(&PartView) -> bool) -> Vec<String> {
    let l = p.parts.iter().filter(|x| pick(x));
    l.map(|x| x.id.clone()).collect()
}

async fn send(
    r: &Rig,
    item: Id,
    p: &TitlePreview,
    parts: &[String],
    files: &[String],
) -> Result<TitleDeleted, Refusal> {
    let print = &p.fingerprint;
    r.svc
        .delete_title(&r.admin, item, print, parts, files, &no_limits())
        .await
}

fn said(e: Refusal) -> (DeleteCode, Value) {
    match e {
        Refusal::Said(s) => (s.code, json!(s.values)),
        Refusal::Engine(e) => panic!("{e:?}"),
    }
}

fn gone(x: &TitleDeleted) -> Vec<(&str, bool)> {
    x.gone.iter().map(|g| (g.path.as_str(), g.listed)).collect()
}

fn left(x: &TitleDeleted) -> Vec<&str> {
    x.left.iter().map(|l| l.path.as_str()).collect()
}

#[tokio::test]
async fn the_preview_lists_every_file_that_can_go() {
    let r = rig();
    let beside = [
        "Film.de.srt",
        "Film.nfo",
        "Film.trickplay/320 - 10x10/0.jpg",
        "Film.trickplay/320 - 10x10/1.jpg",
        "Old.trickplay/320 - 10x10/0.jpg",
        "Subs/Urlaub.srt",
        "RARBG.txt",
        "poster.jpg",
        // Radarr never sees these.
        "@eaDir/x.jpg",
        ".DS_Store",
    ];
    let (_d, film, _) = film_and(&r, &beside, &[]);
    let p = look(&r, film).await;
    let v = serde_json::to_value(&p).unwrap();
    let list = v["parts"][0]["list"].as_array().unwrap().clone();
    let l: Vec<Value> = list
        .iter()
        .map(|x| json!([x["path"], x["kind"], x["needsTick"], x["bytes"], x["count"]]))
        .collect();
    assert_eq!(
        json!(l),
        json!([
            ["Film.de.srt", "subtitle", false, 1, 1],
            ["Film.mkv", "video", false, 1920, 1],
            ["Film.nfo", "nfo", false, 1, 1],
            ["Film.trickplay", "picture", false, null, null],
            ["Old.trickplay", "picture", true, null, null],
            ["RARBG.txt", "other", true, 1, 1],
            ["Subs/Urlaub.srt", "subtitle", true, 1, 1],
            ["poster.jpg", "picture", false, 1, 1],
        ])
    );
    assert!(
        list.iter()
            .all(|x| x["onlyWith"].is_null() && x.get("file").is_none())
    );
    assert_eq!(v["parts"][0]["stays"], json!([]));
    // Read again, it is the same.
    assert_eq!(serde_json::to_value(look(&r, film).await).unwrap(), v);
}

#[tokio::test]
async fn nothing_goes_without_the_whole_list_and_nothing_else_is_taken() {
    let r = rig();
    let beside = ["Film.de.srt", "Urlaub.srt"];
    let (d, film, path) = film_and(&r, &beside, &beside);
    let p = look(&r, film).await;
    let parts = ids(&p, |_| true);
    let all = everything(&p, &parts);
    assert_eq!(all.len(), 3);
    for x in &p.parts[0].list {
        // Also one that needs no tick, and the film itself.
        let files: Vec<String> = all.iter().filter(|id| **id != x.id).cloned().collect();
        let no = send(&r, film, &p, &parts, &files).await.unwrap_err();
        let want = json!({"file": x.path, "files": 1});
        assert_eq!(said(no), (DeleteCode::ListUnconfirmed, want));
    }
    let no = send(&r, film, &p, &parts, &[]).await.unwrap_err();
    assert_eq!(said(no).1["files"], 3);
    let mut more = all.clone();
    more.push("strange".into());
    let no = send(&r, film, &p, &parts, &more).await.unwrap_err();
    assert!(
        matches!(no, Refusal::Engine(EngineError::Invalid { .. })),
        "{no:?}"
    );
    assert!(there(&path) && r.changes().is_empty());
    let done = send(&r, film, &p, &parts, &all).await.unwrap();
    assert!(done.done && done.left.is_empty(), "{done:?}");
    let want = [
        ("Film.de.srt", true),
        ("Film.mkv", true),
        ("Urlaub.srt", true),
    ];
    assert_eq!(gone(&done), want);
    assert!(!d.root.join("Film (1999)/Urlaub.srt").exists());
}

#[tokio::test]
async fn a_folder_that_changed_after_the_preview_is_shown_again() {
    let r = rig();
    let (d, film, path) = film_and(&r, &["Film.de.srt", "notes.txt"], &[]);
    let dir = d.root.join("Film (1999)");
    let p = look(&r, film).await;
    let parts = ids(&p, |_| true);
    let all = everything(&p, &parts);
    let again = async |want: Value| {
        let no = send(&r, film, &p, &parts, &all).await.unwrap_err();
        assert_eq!(said(no), (DeleteCode::ListChanged, json!({"file": want})));
    };
    put(&dir.join("new.txt"));
    again(json!("new.txt")).await;
    std::fs::remove_file(dir.join("new.txt")).unwrap();
    std::fs::write(dir.join("notes.txt"), "another one").unwrap();
    again(json!("notes.txt")).await;
    std::fs::remove_file(dir.join("notes.txt")).unwrap();
    again(Value::Null).await;
    assert!(there(&path) && r.changes().is_empty());
    let p = look(&r, film).await;
    let done = send(&r, film, &p, &parts, &everything(&p, &parts))
        .await
        .unwrap();
    assert!(done.done && !there(&path), "{done:?}");
    assert_eq!(left(&done), ["Film.de.srt"]);
}

/// While the first season goes something happens in the folder of the second.
#[tokio::test]
async fn what_changes_between_two_files_stops_the_second() {
    for (name, before) in [
        ("Season 2/notes.txt", true),
        ("Season 2/new.txt", false),
        ("Season 2/e2.mkv", false),
    ] {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let more = d.root.join("Show").join(name);
        if before {
            put(&more);
        }
        let first = paths[0].clone();
        r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p).unwrap();
            if p == first {
                std::fs::write(&more, "written meanwhile").unwrap();
            }
        }));
        let done = delete_ticked(&r, show, |x| x.season != Some(3))
            .await
            .unwrap();
        assert_eq!(
            done.code,
            Some(DeleteCode::DeleteUnfinished),
            "{name}: {done:?}"
        );
        assert_eq!(
            done.parts[1].why.code,
            Some(DeleteCode::ListChanged),
            "{name}"
        );
        assert!(
            !there(&paths[0]) && there(&paths[1]) && there(&paths[2]),
            "{name}"
        );
        assert_eq!(gone(&done), [("Season 1/e1.mkv", true)], "{name}");
        assert!(left(&done).contains(&"Season 2/e1.mkv"), "{name}: {done:?}");
    }
}

/// Both versions in one folder: what is of the 4K one is not surely of the normal one, but with both chosen it is of one that goes.
#[tokio::test]
async fn a_file_of_two_parts_needs_a_tick_only_when_none_of_them_has_it_for_sure() {
    let r = rig();
    let four = uhd(&r, ArrKind::Radarr);
    let d = Disk::new(&r);
    let film = d.film(&r);
    let hd = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    let k4 = d.file(&r, film, "Film (1999)/Film - 2160p.mkv", 3840);
    film_in(&mut r.world.lock().unwrap(), &hd);
    film_in(&mut four.lock().unwrap(), &k4);
    put(&d.root.join("Film (1999)/Film - 2160p.de.srt"));
    let p = look(&r, film).await;
    let of = |q: &str| {
        let part = p.parts.iter().find(|x| x.quality == q).unwrap();
        let x = part.list.iter().find(|x| x.path.ends_with(".srt")).unwrap();
        (x.id.clone(), x.needs_tick)
    };
    assert_eq!((of("hd").1, of("4k").1), (true, false), "{p:?}");
    assert_eq!(of("hd").0, of("4k").0, "one file, one id");
    let no = delete(&r, film, |x| x.quality == "hd").await.unwrap_err();
    assert_eq!(code(no), DeleteCode::ListUnconfirmed);
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&hd) && !there(&k4), "{done:?}");
    assert_eq!(left(&done), ["Film - 2160p.de.srt"]);
}

/// Seasons 1 and 2 with one episode each, and a file with one of each.
fn with_double(r: &Rig, name: &str) -> (Disk, Id, Vec<String>, String) {
    let d = Disk::new(r);
    let paths = d.show(r, &[1, 2]);
    let path = format!("Show/Season 1/{name}");
    let double = d.file(r, first_episode(r), &path, 1800);
    let mut w = r.world.lock().unwrap();
    show_in(&mut w, &[(1, &paths[0]), (2, &paths[1])]);
    w.import(1, &[(1, 6), (2, 6)], &double, How::ByHand);
    drop(w);
    (d, show_id(r), paths, double)
}

#[tokio::test]
async fn a_file_of_two_seasons_goes_only_with_both() {
    let r = rig();
    let (d, show, paths, double) = with_double(&r, "Show - S01E06-S02E06.mkv");
    let subtitle = d.root.join("Show/Season 1/Show - S01E06-S02E06.de.srt");
    put(&subtitle);
    let p = look(&r, show).await;
    let both = ids(&p, |_| true);
    let want = [
        "Season 1/Show - S01E06-S02E06.de.srt",
        "Season 1/Show - S01E06-S02E06.mkv",
    ];
    for x in &p.parts {
        let l: Vec<_> = x.list.iter().filter(|l| l.only_with.is_some()).collect();
        let paths: Vec<_> = l.iter().map(|l| l.path.as_str()).collect();
        assert_eq!(paths, want, "{x:?}");
        assert!(
            l.iter()
                .all(|l| !l.needs_tick && l.only_with.as_ref() == Some(&both))
        );
        assert_eq!(x.stays[0].code(), DeleteCode::OtherSeason);
    }
    assert_eq!(everything(&p, &both).len(), 4, "each once");
    // Season 1 alone: its id is none of what goes.
    let one = ids(&p, |x| x.season == Some(1));
    let all = everything(&p, &both);
    let no = send(&r, show, &p, &one, &all).await.unwrap_err();
    assert!(
        matches!(no, Refusal::Engine(EngineError::Invalid { .. })),
        "{no:?}"
    );
    assert!(r.changes().is_empty());
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && !there(&paths[0]), "{done:?}");
    assert!(there(&double) && subtitle.exists(), "they stay: {done:?}");
    assert_eq!(gone(&done), [("Season 1/e1.mkv", true)]);
    assert!(done.left.is_empty() && done.stays[0].code() == DeleteCode::OtherSeason);
    // Both, without the ids of the double file.
    let p = look(&r, show).await;
    let both = ids(&p, |_| true);
    let files: Vec<String> = (listed(&p, &both).into_iter())
        .filter(|x| x.only_with.is_none())
        .map(|x| x.id)
        .collect();
    let no = send(&r, show, &p, &both, &files).await.unwrap_err();
    assert_eq!(said(no).0, DeleteCode::ListUnconfirmed);
    takes_along(&r, vec![subtitle.clone()]);
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(done.done && done.item_gone && !there(&double), "{done:?}");
    assert!(
        done.gone.len() == 3 && done.gone.iter().all(|x| x.listed),
        "{done:?}"
    );
}

/// Sonarr reads the episode in the name of what lies beside a file. When that is not surely one of the double file, it may keep it with
/// another episode: it can go with either season, and needs a tick.
#[tokio::test]
async fn what_lies_beside_a_file_of_two_seasons_may_be_of_another_episode() {
    for (name, beside) in [
        ("e2.mkv", "e2.de.srt"),
        ("Show - S01E07-S02E01.mkv", "Show - S01E07-S02E01.de.srt"),
        (
            "Show 2 - S01E06-S02E06.mkv",
            "Show 2 - S01E06-S02E06.de.srt",
        ),
    ] {
        let r = rig();
        let (d, show, paths, double) = with_double(&r, name);
        let more = d.root.join("Show/Season 1").join(beside);
        put(&more);
        takes_along(&r, vec![more.clone()]);
        let p = look(&r, show).await;
        for x in &p.parts {
            let l = x.list.iter().find(|l| l.path.ends_with(beside)).unwrap();
            assert!(l.needs_tick && l.only_with.is_none(), "{x:?}");
        }
        let one = |x: &PartView| x.season == Some(1);
        let no = delete(&r, show, one).await.unwrap_err();
        assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{name}");
        assert!(more.exists() && there(&paths[0]));
        let done = delete_ticked(&r, show, one).await.unwrap();
        assert!(there(&double) && !more.exists(), "{name}: {done:?}");
        assert!(done.gone.iter().all(|x| x.listed), "{name}: {done:?}");
    }
}

/// One of the two seasons can not go: the file they share never does.
#[tokio::test]
async fn a_file_of_two_seasons_stays_while_one_of_them_can_not_go() {
    let r = rig();
    let (d, show, _, double) = with_double(&r, "Show - S01E06-S02E06.mkv");
    // An episode of season 2 the library does not have.
    let new = d.root.join("Show/Season 2/Show S02E09.mkv");
    put(&new);
    (r.world.lock().unwrap()).import(1, &[(2, 9)], new.to_str().unwrap(), How::ByHand);
    let p = look(&r, show).await;
    let l: Vec<_> = p
        .parts
        .iter()
        .map(|x| (x.possible, x.list.is_empty()))
        .collect();
    assert_eq!(l, [(true, false), (false, true)], "{p:?}");
    let done = delete(&r, show, |x| x.possible).await.unwrap();
    assert!(there(&double) && done.done, "{done:?}");
}

/// It must not happen. When it does the answer says it.
#[tokio::test]
async fn what_went_without_being_named_is_told() {
    let r = rig();
    let names = [1, 2].map(|n| (n, format!("Show/Season {n}/Show S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    let more = d.root.join("Show/Season 2/Show S02E01.de.srt");
    put(&more);
    takes_along(&r, vec![more]);
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    let want = [
        ("Season 1/Show S01E01.mkv", true),
        ("Season 2/Show S02E01.de.srt", false),
    ];
    assert_eq!(gone(&done), want, "{done:?}");
}

/// Radarr deletes what lies beside a film it only has to forget, too.
#[tokio::test]
async fn what_lies_beside_a_film_that_is_gone_already_is_listed_as_well() {
    let r = rig();
    let (d, film, path) = film_and(&r, &["Urlaub.srt", "Film.de.srt"], &[]);
    std::fs::remove_file(&path).unwrap();
    let p = look(&r, film).await;
    let l: Vec<_> = p.parts[0]
        .list
        .iter()
        .map(|x| (x.path.as_str(), x.needs_tick))
        .collect();
    assert_eq!(l, [("Film.de.srt", false), ("Urlaub.srt", true)], "{p:?}");
    assert!(delete(&r, film, |_| true).await.is_err());
    assert!(d.root.join("Film (1999)/Urlaub.srt").exists() && r.changes().is_empty());
}

/// The subtitle of a file the person may not see would tell its name.
#[tokio::test]
async fn a_file_of_something_hidden_is_not_named() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    d.file(&r, other, "Film (1999)/Private.mkv", 1280);
    put(&d.root.join("Film (1999)/Private.de.srt"));
    let limits: Sight = Arc::new(move |ids| {
        let closed = ids.iter().filter(|id| **id == other);
        Ok(closed.copied().collect())
    });
    let p = r.svc.preview_title(&r.admin, film, &limits).await.unwrap();
    assert_eq!(p.parts[0].why.code, Some(DeleteCode::Hidden), "{p:?}");
    assert!(!serde_json::to_string(&p).unwrap().contains("Private"));
    assert!(there(&path));
}

/// HD and 4K under the same name in two folders: nobody could tell what he ticks.
#[tokio::test]
async fn files_with_the_same_name_in_two_folders_are_told_apart() {
    let r = rig();
    let four = uhd(&r, ArrKind::Radarr);
    let d = Disk::new(&r);
    let film = d.film(&r);
    let hd = d.file(&r, film, "HD/Film (1999)/Film.mkv", 1920);
    let k4 = d.file(&r, film, "4K/Film (1999)/Film.mkv", 3840);
    film_in(&mut r.world.lock().unwrap(), &hd);
    film_in(&mut four.lock().unwrap(), &k4);
    for n in ["HD/Film (1999)/Urlaub.srt", "4K/Film (1999)/Urlaub.srt"] {
        put(&d.root.join(n));
    }
    put(&d.root.join("HD/Film (1999)/notes.txt"));
    let p = look(&r, film).await;
    let mut l: Vec<_> = (p.parts.iter())
        .flat_map(|x| x.list.iter().map(|l| l.path.as_str()))
        .collect();
    l.sort_unstable();
    let want = [
        "4K/Film (1999)/Film.mkv",
        "4K/Film (1999)/Urlaub.srt",
        "HD/Film (1999)/Film.mkv",
        "HD/Film (1999)/Urlaub.srt",
        "notes.txt",
    ];
    assert_eq!(l, want);
    let done = delete_ticked(&r, film, |x| x.quality == "4k")
        .await
        .unwrap();
    assert_eq!(gone(&done), [("4K/Film (1999)/Film.mkv", true)]);
    assert_eq!(left(&done), ["4K/Film (1999)/Urlaub.srt"]);
    assert!(there(&hd) && !there(&k4));
}

/// `DiskScanService.FilterPaths` leaves extras out: they are not listed, they stay and are named. What Radarr says it keeps is listed.
#[tokio::test]
async fn what_the_services_never_look_at_is_not_listed_but_named() {
    let names = ["extras/own-notes.txt", ".notes/own.txt", "Film-other.txt"];
    let r = rig();
    let (d, film, path) = film_and(&r, &names, &[]);
    r.world.lock().unwrap().extras = Some(vec![]);
    let p = look(&r, film).await;
    let of = |p: &TitlePreview| -> Vec<String> {
        let l = p.parts[0].list.iter().map(|x| x.path.clone());
        l.collect()
    };
    let stays =
        |l: &[engine_requests::Stay]| -> Vec<String> { l.iter().map(|x| x.name.clone()).collect() };
    assert_eq!(of(&p), ["Film.mkv"]);
    assert_eq!(
        stays(&p.parts[0].stays),
        ["Film-other.txt", "own-notes.txt"]
    );
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(
        done.done && !there(&path) && done.left.is_empty(),
        "{done:?}"
    );
    assert_eq!(stays(&done.stays), ["Film-other.txt", "own-notes.txt"]);
    for n in names {
        assert!(d.root.join("Film (1999)").join(n).exists(), "{n}");
    }
    // Radarr names it, or does not say what it keeps.
    for says in [true, false] {
        let r = rig();
        let (_d, film, _) = film_and(&r, &names[..1], &[]);
        let row = json!({"movieId": 1, "movieFileId": 11, "relativePath": names[0]});
        r.world.lock().unwrap().extras = says.then(|| vec![row]);
        let p = look(&r, film).await;
        assert_eq!(of(&p), ["Film.mkv", "extras/own-notes.txt"], "{says}");
        assert_eq!(to_tick(&p), ["extras/own-notes.txt"], "{says}");
    }
    // The pictures in it have names of their own, and no ending the services leave out.
    let r = rig();
    let (_d, film, _) = film_and(&r, &["Film-trailer.trickplay/320 - 10x10/0.jpg"], &[]);
    r.world.lock().unwrap().extras = Some(vec![]);
    let p = look(&r, film).await;
    assert_eq!(of(&p), ["Film-trailer.trickplay", "Film.mkv"]);
}

/// What no name says Sonarr is asked: `Show/Bonus/Pilot.srt`. It only ever adds to the list, and no answer is no "no".
#[tokio::test]
async fn sonarr_is_asked_how_it_reads_what_no_name_says() {
    fn nothing(_: &str) -> Value {
        Value::Null
    }
    fn first(path: &str) -> Value {
        if !path.ends_with("Pilot.srt") {
            return Value::Null;
        }
        json!({"seasonNumber": 1, "episodeNumbers": [1], "absoluteEpisodeNumbers": [], "fullSeason": false})
    }
    fn third_counted(path: &str) -> Value {
        if !path.ends_with("Pilot.srt") {
            return Value::Null;
        }
        json!({"seasonNumber": 0, "episodeNumbers": [], "absoluteEpisodeNumbers": [3], "fullSeason": false})
    }
    fn odd(_: &str) -> Value {
        json!({"seasonNumber": "one"})
    }
    type Says = Option<fn(&str) -> Value>;
    let top = ["Bonus/Pilot.srt", "logo.png", "tvshow.nfo"];
    /// Its name, the answer, whether no episode has a number through the show, and what needs a tick with season 1 and with season 2.
    type Case<'a> = (&'a str, Says, bool, &'a [&'a str], &'a [&'a str]);
    let cases: [Case<'_>; 6] = [
        ("nothing", Some(nothing), false, &top[..1], &top[..1]),
        // That it reads one season does not say that it keeps the file with that one.
        ("season 1", Some(first), false, &top[..1], &top[..1]),
        (
            "of season 2 as counted",
            Some(third_counted),
            false,
            &top[..1],
            &top[..1],
        ),
        (
            "counted, unknown",
            Some(third_counted),
            true,
            &top[..1],
            &top[..1],
        ),
        ("no sense", Some(odd), false, &top[..2], &top[..2]),
        ("no such route", None, false, &top[..2], &top[..2]),
    ];
    for (name, says, uncounted, one, two) in cases {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        for n in top {
            put(&d.root.join("Show").join(n));
        }
        {
            let mut w = r.world.lock().unwrap();
            w.parses = says;
            w.no_parse = says.is_none();
            // Two episodes in each season.
            for e in w.episodes.values_mut().filter(|_| !uncounted) {
                let n = |k: &str| e[k].as_u64().unwrap();
                e["absoluteEpisodeNumber"] =
                    json!((n("seasonNumber").max(1) - 1) * 2 + n("episodeNumber"));
            }
        }
        let p = look(&r, show).await;
        for (season, want) in [(1, one), (2, two)] {
            let part = p.parts.iter().find(|x| x.season == Some(season)).unwrap();
            let l: Vec<_> = part.list.iter().filter(|x| x.needs_tick).collect();
            let l: Vec<_> = l.iter().map(|x| x.path.as_str()).collect();
            assert_eq!(l, want, "{name}, season {season}: {p:?}");
        }
        if !one.is_empty() {
            let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
            assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{name}");
            assert!(there(&paths[0]));
        }
    }
}

/// A file that comes while the first season goes was never asked about: it counts as one of every season.
#[tokio::test]
async fn an_answer_is_never_used_for_a_file_that_is_new() {
    let r = rig();
    let (d, show, paths) = plain_show(&r);
    let new = d.root.join("Show/Bonus/Pilot.srt");
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        put(&new);
    }));
    let done = delete(&r, show, |x| x.season != Some(3)).await.unwrap();
    assert!(
        !done.done && !there(&paths[0]) && there(&paths[1]),
        "{done:?}"
    );
    assert_eq!(done.parts[1].why.code, Some(DeleteCode::ListChanged));
}

/// `320 - 10x10/0.jpg` is S10E10 to Sonarr: with season 10 go the preview pictures of all the others.
#[tokio::test]
async fn preview_pictures_may_go_with_season_10() {
    let r = rig();
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 10]);
    show_in(
        &mut r.world.lock().unwrap(),
        &[(1, &paths[0]), (10, &paths[1])],
    );
    put(&d
        .root
        .join("Show/Season 1/Show S01E01.trickplay/320 - 10x10/0.jpg"));
    let p = look(&r, show_id(&r)).await;
    let l: Vec<_> = (p.parts.iter())
        .map(|x| {
            (
                x.season,
                x.list.iter().any(|l| l.path.ends_with(".trickplay")),
            )
        })
        .collect();
    assert_eq!(l, [(Some(1), true), (Some(10), true)], "{p:?}");
}

/// The one exception of the ticks: the small `season.nfo` right in the folder of a season is named and goes without one.
#[tokio::test]
async fn only_the_season_nfo_of_a_season_folder_needs_no_tick() {
    use engine_requests::TitleFileKind as Kind;
    for (path, size, link, free) in [
        ("Season 02/season.nfo", 999_999, false, true),
        ("Season 02/SEASON.NFO", 10, false, true),
        ("Specials/season.nfo", 10, false, true),
        ("Season 02/season.nfo", 1_000_000, false, false),
        ("Season 02/season.nfo", 10, true, false),
        ("season.nfo", 10, false, false),
        ("Season 02/Subs 1/season.nfo", 10, false, false),
        ("Bonus 02/season.nfo", 10, false, false),
        ("Season 02/season2.nfo", 10, false, false),
        ("Season 02/German.srt", 10, false, false),
        ("Season 02/cover.jpg", 10, false, false),
    ] {
        let r = rig();
        // Sonarr reads something in every one of them.
        r.world.lock().unwrap().parses = Some(
            |_| json!({"seasonNumber": 1, "episodeNumbers": [1], "absoluteEpisodeNumbers": [], "fullSeason": false}),
        );
        let (d, show, paths) = plain_show(&r);
        let file = d.root.join("Show").join(path);
        put(&file);
        let real = d.root.join("elsewhere.nfo");
        if link {
            std::fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink(&real, &file).unwrap();
        }
        std::fs::write(if link { &real } else { &file }, "x".repeat(size)).unwrap();
        let p = look(&r, show).await;
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        let x = one.list.iter().find(|x| x.path == path);
        let x = x.unwrap_or_else(|| panic!("{path} is not named: {p:?}"));
        assert_eq!(x.needs_tick, !free, "{path} {size} {link}");
        assert_eq!(x.kind == Kind::SeasonInfo, free, "{path} {size} {link}");
        // Another one in its place is shown first.
        let (parts, files) = (
            ids(&p, |x| x.season == Some(1)),
            everything(&p, std::slice::from_ref(&one.id)),
        );
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, "y".repeat(size)).unwrap();
        let no = send(&r, show, &p, &parts, &files).await.unwrap_err();
        assert_eq!(code(no), DeleteCode::ListChanged, "{path}");
        assert!(there(&paths[0]) && r.changes().is_empty());
        if free {
            takes_along(&r, vec![file]);
            let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
            let l = done.gone.iter().find(|x| x.path == path).unwrap();
            assert!(l.listed && l.kind == Kind::SeasonInfo, "{done:?}");
        }
    }
    assert_eq!(json!(Kind::SeasonInfo), json!("season_info"));
}

/// It clearly reads nothing in `Season 2 folder`: not listed, but named as what stays with their own season.
#[tokio::test]
async fn pictures_of_a_season_are_not_listed_when_sonarr_reads_nothing() {
    let r = rig();
    let (d, show, _) = plain_show(&r);
    for n in ["folder.jpg", "poster.jpg"] {
        put(&d.root.join("Show/Season 2").join(n));
    }
    let p = look(&r, show).await;
    let all = p.parts.iter().flat_map(|x| &x.list);
    assert!(all.clone().all(|x| !x.path.ends_with(".jpg")), "{p:?}");
    for x in &p.parts {
        let l: Vec<_> = x
            .stays
            .iter()
            .map(|s| (s.name.as_str(), s.code()))
            .collect();
        let two = [
            ("folder.jpg", DeleteCode::Extra),
            ("poster.jpg", DeleteCode::Extra),
        ];
        let want = if x.season == Some(2) { &two[..] } else { &[] };
        assert_eq!(l, want, "{x:?}");
    }
}

/// Radarr and Sonarr delete the preview pictures one by one and leave the folders: with no file in them they are gone.
#[tokio::test]
async fn an_empty_folder_of_preview_pictures_is_gone() {
    for one_stays in [false, true] {
        let r = rig();
        let names = [
            "Film.trickplay/320 - 10x10/0.jpg",
            "Film.trickplay/640 - 10x10/0.jpg",
        ];
        let (d, film, _) = film_and(&r, &names, &[]);
        let all = names.map(|n| d.root.join("Film (1999)").join(n));
        let taken = all[usize::from(one_stays)..].to_vec();
        takes_along(&r, taken);
        let done = delete(&r, film, |_| true).await.unwrap();
        assert!(all[0].parent().unwrap().is_dir());
        let went = [("Film.mkv", true), ("Film.trickplay", true)];
        if one_stays {
            assert_eq!(gone(&done), went[..1]);
            assert_eq!(left(&done), ["Film.trickplay"]);
        } else {
            assert_eq!(gone(&done), went);
            assert!(done.left.is_empty(), "{done:?}");
        }
    }
}

/// A special is found by its title, and Sonarr does not say so: with the specials nothing is left out, whatever its name.
#[tokio::test]
async fn the_notes_on_the_show_are_named_with_the_specials() {
    let r = rig();
    let names = [0, 1].map(|n| (n, format!("Show/Season {n}/Show S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    for n in ["tvshow.nfo", "poster.jpg", "Pilot.srt"] {
        put(&d.root.join("Show").join(n));
    }
    let p = look(&r, show).await;
    let one = p.parts.iter().find(|x| x.season == Some(0)).unwrap();
    let l: Vec<_> = (one.list.iter())
        .map(|x| (x.path.as_str(), x.needs_tick))
        .collect();
    assert_eq!(
        l,
        [
            ("Pilot.srt", true),
            ("Season 0/Show S00E01.mkv", false),
            ("poster.jpg", true),
            ("tvshow.nfo", false)
        ]
    );
}

/// What the list of a season says of one file: whether it needs a tick, `None` when it is not in it.
fn in_list(p: &TitlePreview, season: u32, path: &str) -> Option<bool> {
    let one = p.parts.iter().find(|x| x.season == Some(season)).unwrap();
    let mut l = one.list.iter().filter(|x| x.path == path);
    l.next().map(|x| x.needs_tick)
}

/// The names Sonarr itself keeps for a show or season prove nothing: without its clear answer about this very file each of them is named.
#[tokio::test]
async fn no_name_of_a_picture_or_note_is_enough_to_leave_it_out() {
    let pictures = [
        "poster.jpg",
        "fanart.jpg",
        "folder.jpg",
        "season02-poster.jpg",
        "Season 2/poster.jpg",
        "Season 2/Season 2.jpg",
    ];
    let notes = ["tvshow.nfo", ".plexmatch", "desktop.ini"];
    type Says = fn(&str) -> (u16, Value);
    let cases: [(&str, Says, Option<bool>, Option<bool>); 5] = [
        (
            "nothing",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    no_episode()
                }
            },
            None,
            None,
        ),
        ("season 1", |_| reads(1), Some(true), Some(false)),
        (
            "no answer",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (500, json!({}))
                }
            },
            Some(true),
            Some(false),
        ),
        (
            "nothing, not even in its own",
            |_| no_episode(),
            Some(true),
            Some(false),
        ),
        (
            "an old answer",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (200, json!({"title": "y", "customFormatScore": 0}))
                }
            },
            Some(true),
            Some(false),
        ),
    ];
    for (name, says, picture, note) in cases {
        let r = rig();
        let (d, show, _) = plain_show(&r);
        for n in pictures.iter().chain(&notes) {
            put(&d.root.join("Show").join(n));
        }
        r.world.lock().unwrap().on_parse = Some(Box::new(says));
        let p = look(&r, show).await;
        for n in pictures {
            // The three pictures of another season stay whatever it reads in them, as long as its answer is clear.
            let of_season = ["season02-poster.jpg", "Season 2/poster.jpg"].contains(&n);
            let want = picture.filter(|_| name != "season 1" || !of_season);
            assert_eq!(in_list(&p, 1, n), want, "{name}, {n}: {p:?}");
        }
        for n in notes {
            assert_eq!(in_list(&p, 1, n), note, "{name}, {n}: {p:?}");
        }
    }
}

/// `tvshow.nfo` is left out only in the folder of the show, by its very name, as a small file, and only when Sonarr reads nothing.
#[tokio::test]
async fn the_note_on_the_show_is_left_out_only_in_its_place() {
    let nothing: fn(&str) -> (u16, Value) = |p| {
        if p.ends_with(".mkv") {
            reads(1)
        } else {
            no_episode()
        }
    };
    let another: fn(&str) -> (u16, Value) = |p| {
        if p.ends_with(".mkv") {
            reads(1)
        } else {
            reads(2)
        }
    };
    for (path, size, says, want) in [
        ("tvshow.nfo", 10, nothing, None),
        ("tvshow.nfo", 10, another, Some(false)),
        ("tvshow.nfo", 1_000_000, nothing, Some(true)),
        ("TVShow.nfo", 10, nothing, Some(false)),
        ("Season 2/tvshow.nfo", 10, nothing, Some(false)),
        ("extras/tvshow.nfo", 10, nothing, Some(false)),
    ] {
        let r = rig();
        let (d, show, _) = plain_show(&r);
        let file = d.root.join("Show").join(path);
        put(&file);
        std::fs::write(&file, "x".repeat(size)).unwrap();
        r.world.lock().unwrap().on_parse = Some(Box::new(says));
        let p = look(&r, show).await;
        assert_eq!(in_list(&p, 1, path), want, "{path} {size}: {p:?}");
    }
}

/// The name of a folder like `extras` leaves nothing out. With the season that goes a video or something unknown always needs a tick;
/// what lies with the show or another season is left out by a clear answer about this very file.
#[tokio::test]
async fn extras_are_left_out_only_by_a_clear_answer() {
    let mine = [
        "Season 1/extras/Bloopers.mkv",
        "Season 1/extras/clip.f4v",
        "Season 1/extras/notes.xyz",
        "Season 1/extras/German.srt",
    ];
    let others = [
        "extras/Bloopers.mkv",
        "extras/notes.xyz",
        "extras/German.srt",
        "extras/cover.jpg",
        "Season 2/extras/Bloopers.mkv",
    ];
    let picture = "Season 1/extras/cover.jpg";
    type Says = fn(&str) -> (u16, Value);
    let own = |p: &str| p.ends_with("/e1.mkv");
    // The answer, and whether it is a clear one that is not of season 1.
    let cases: [(&str, Says, bool); 4] = [
        (
            "nothing",
            |p| {
                if p.ends_with("/e1.mkv") {
                    reads(1)
                } else {
                    no_episode()
                }
            },
            true,
        ),
        ("season 1", |_| reads(1), false),
        (
            "no answer",
            |p| {
                if p.ends_with("/e1.mkv") {
                    reads(1)
                } else {
                    (500, json!({}))
                }
            },
            false,
        ),
        ("nothing, not even in its own", |_| no_episode(), false),
    ];
    for (name, says, clear) in cases {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        assert!(own(&paths[0]), "{paths:?}");
        let trailer = "Season 1/Teaser-trailer.mkv";
        for n in mine.iter().chain(&others).chain([&picture, &trailer]) {
            put(&d.root.join("Show").join(n));
        }
        r.world.lock().unwrap().on_parse = Some(Box::new(says));
        let p = look(&r, show).await;
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        assert!(one.possible, "{name}: {one:?}");
        for n in mine {
            assert_eq!(in_list(&p, 1, n), Some(true), "{name}, {n}: {one:?}");
        }
        let want = (!clear).then_some(true);
        for n in others.iter().chain([&picture]) {
            assert_eq!(in_list(&p, 1, n), want, "{name}, {n}: {one:?}");
        }
        // Only the folder makes an extra: this one is named as what stays, like every video beside the episodes.
        assert_eq!(in_list(&p, 1, trailer), None, "{name}: {one:?}");
        assert!(
            one.stays.iter().any(|s| trailer.ends_with(&s.name)),
            "{name}: {one:?}"
        );
        // They are marked for the one line of the apps, and nothing else is.
        for x in &one.list {
            let is = x.path.contains("extras/");
            assert_eq!(x.extra, is, "{name}: {x:?}");
            // What needs a tick does not stand under what stays as well.
            assert!(
                !one.stays.iter().any(|s| x.path.ends_with(&s.name)),
                "{name}: {one:?}"
            );
        }
        let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
        assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{name}");
        if name != "nothing" {
            continue;
        }
        // Confirmed and left by Sonarr: the answer says that each is still there.
        let done = delete_ticked(&r, show, |x| x.season == Some(1))
            .await
            .unwrap();
        assert!(done.done && !there(&paths[0]), "{name}: {done:?}");
        for n in mine {
            assert!(
                left(&done).contains(&n) && d.root.join("Show").join(n).exists(),
                "{name}, {n}: {done:?}"
            );
        }
    }
}

/// A true episode that lies in a folder for extras by mistake: Sonarr has it on record, so it is never marked as an extra, and no tick
/// is enough for it. The very same file without the record is one.
#[tokio::test]
async fn an_episode_in_a_folder_for_extras_is_no_extra() {
    type Says = fn(&str) -> (u16, Value);
    let of_two: Says = |p| {
        if p.ends_with("/e1.mkv") {
            reads(1)
        } else {
            reads(2)
        }
    };
    let silent: Says = |p| {
        if p.ends_with("/e1.mkv") {
            reads(1)
        } else {
            (500, json!({}))
        }
    };
    // Where it lies, the answer, whether Sonarr has it, and what season 1 says: can it go, and is the file in its list?
    for (path, says, held, possible, listed) in [
        ("extras/Show S02E02.mkv", silent, false, true, true),
        ("extras/Show S02E02.mkv", silent, true, false, false),
        ("extras/Show S02E02.mkv", of_two, true, true, false),
        ("Season 1/extras/Show S02E02.mkv", of_two, false, true, true),
        (
            "Season 1/extras/Show S02E02.mkv",
            of_two,
            true,
            false,
            false,
        ),
        // Not even its ending is one Sonarr knows, and only the name says trailer: a tick is not enough.
        ("Season 1/Teaser-trailer.f4v", silent, false, false, false),
    ] {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let file = d.root.join("Show").join(path);
        put(&file);
        {
            let mut w = r.world.lock().unwrap();
            w.on_parse = Some(Box::new(says));
            if held {
                let id = *w.series.keys().next().unwrap();
                w.import(id, &[(2, 2)], file.to_str().unwrap(), How::ByHand);
                w.series.get_mut(&id).unwrap()["path"] = json!(d.root.join("Show"));
            }
        }
        let p = look(&r, show).await;
        let what = format!("{path}, on record {held}: {p:?}");
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        assert_eq!(one.possible, possible, "{what}");
        let l: Vec<_> = one.list.iter().filter(|x| x.path == path).collect();
        assert_eq!(l.len(), usize::from(listed), "{what}");
        assert!(l.iter().all(|x| x.extra && x.needs_tick), "{what}");
        if !possible {
            assert_eq!(one.why.code, Some(DeleteCode::FileBesideUnsafe), "{what}");
            assert!(
                delete_ticked(&r, show, |x| x.season == Some(1))
                    .await
                    .is_err()
            );
            assert!(
                there(&paths[0]) && file.exists() && r.changes().is_empty(),
                "{what}"
            );
        }
        // Not in any other part either.
        let marked = |x: &Listed| x.path == path && x.extra && held;
        assert!(!p.parts.iter().flat_map(|x| &x.list).any(marked), "{what}");
    }
}

/// A video that only its name calls a trailer: beside the episodes that go it is named as what stays, elsewhere it is left out only when
/// Sonarr clearly reads no episode in it and has it as none.
#[tokio::test]
async fn a_trailer_outside_its_season_is_left_out_only_by_a_clear_nothing() {
    type Says = fn(&str) -> (u16, Value);
    let nothing: Says = |p| {
        if p.ends_with("/e1.mkv") {
            reads(1)
        } else {
            no_episode()
        }
    };
    let silent: Says = |p| {
        if p.ends_with("/e1.mkv") {
            reads(1)
        } else {
            (500, json!({}))
        }
    };
    let of_two: Says = |p| {
        if p.ends_with("/e1.mkv") {
            reads(1)
        } else {
            reads(2)
        }
    };
    // Its answer, whether Sonarr has it as an episode, and whether it is in the list of season 1; `None`: the season is locked.
    for (path, says, held, listed) in [
        ("Show-trailer.mkv", nothing, false, Some(false)),
        ("Show-trailer.mkv", silent, false, Some(true)),
        ("Show-trailer.mkv", of_two, false, Some(true)),
        ("Show-trailer.mkv", silent, true, None),
        ("Season 2/Teaser-trailer.mkv", nothing, false, Some(false)),
        ("Season 2/Teaser-trailer.mkv", silent, false, Some(true)),
        ("Season 1/Teaser-trailer.mkv", silent, false, Some(false)),
    ] {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let file = d.root.join("Show").join(path);
        put(&file);
        {
            let mut w = r.world.lock().unwrap();
            w.on_parse = Some(Box::new(says));
            if held {
                let id = *w.series.keys().next().unwrap();
                w.import(id, &[(2, 2)], file.to_str().unwrap(), How::ByHand);
                w.series.get_mut(&id).unwrap()["path"] = json!(d.root.join("Show"));
            }
        }
        let p = look(&r, show).await;
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        let what = format!("{path}, on record {held}: {one:?}");
        let Some(listed) = listed else {
            assert_eq!(one.why.code, Some(DeleteCode::FileBesideUnsafe), "{what}");
            assert!(
                delete_ticked(&r, show, |x| x.season == Some(1))
                    .await
                    .is_err()
            );
            assert!(there(&paths[0]) && file.exists(), "{what}");
            continue;
        };
        assert!(one.possible, "{what}");
        let l: Vec<_> = one.list.iter().filter(|x| x.path == path).collect();
        assert_eq!(l.len(), usize::from(listed), "{what}");
        assert!(
            l.iter().all(|x| x.needs_tick && x.trailer && !x.extra),
            "{what}"
        );
        let stays = one.stays.iter().any(|s| path.ends_with(&s.name));
        assert_eq!(stays, path.starts_with("Season 1/"), "{what}");
        if listed {
            let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
            assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{what}");
        }
    }
}

/// Said to stay, or left out by a clear answer, and gone all the same: the answer names it.
#[tokio::test]
async fn a_trailer_that_went_all_the_same_is_named() {
    for name in ["Season 1/Teaser-trailer.mkv", "Teaser-trailer.mkv"] {
        lies_about(name).await;
    }
}

/// Preview pictures nobody can say the season of are named: neither the record of a video nor Sonarr speaks of them.
#[tokio::test]
async fn preview_pictures_of_nobody_are_named() {
    let r = rig();
    // The season is in the names: without one, a file is not said to be of the video beside it.
    let names = [1, 2, 3].map(|n| (n, format!("Show/Season {n}/Show S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    for n in ["Season 2/Show S02E01", "Bonus/Pilot"] {
        put(&d.root.join(format!("Show/{n}.trickplay/320 - 10x10/0.jpg")));
    }
    let p = look(&r, show).await;
    assert_eq!(in_list(&p, 1, "Bonus/Pilot.trickplay"), Some(true), "{p:?}");
    assert_eq!(
        in_list(&p, 1, "Season 2/Show S02E01.trickplay"),
        None,
        "{p:?}"
    );
}

/// Sonarr counts the file to season 2, the library to season 1: season 1 is never called deleted while it is there.
#[tokio::test]
async fn a_season_is_not_gone_while_its_file_is_counted_to_another() {
    let code_of = |p: &TitlePreview, n| {
        let one = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
        (one.possible, one.why.code)
    };
    let differs = Some(DeleteCode::FileSeasonDiffers);
    for (other, name) in [
        (false, "Show/Season 1/Pilot.mkv"),
        (true, "Show/Season 1/Pilot.mkv"),
        (true, "Show/Season 1/Show S02E01.mkv"),
    ] {
        let r = rig();
        let mut names = vec![(1, name.to_owned())];
        if other {
            names.push((1, "Show/Season 1/Show S01E02.mkv".to_owned()));
        }
        let d = Disk::new(&r);
        drop(d.show(&r, &[]));
        let show = show_id(&r);
        let season = d.item(&r, "season", "show-1", Some(show), json!({}));
        sql(&r, move |c| {
            let q = "INSERT INTO season(item_id,number) VALUES (?1,1)";
            c.execute(q, [raw(season)]).unwrap();
        });
        let mut paths = Vec::new();
        for (e, (_, name)) in (1..).zip(&names) {
            let key = format!("show-1-{e}");
            let i = d.item(&r, "episode", &key, Some(season), json!({}));
            sql(&r, move |c| {
                let q = "INSERT INTO episode(item_id,number,season_number) VALUES (?1,?2,1)";
                c.execute(q, rusqlite::params![raw(i), e]).unwrap();
            });
            paths.push(d.file(&r, i, name, 1920 + e));
        }
        {
            let mut w = r.world.lock().unwrap();
            let l = [1, 2].map(|n| json!({"seasonNumber": n, "monitored": true}));
            let id = w.add(
                "series",
                json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": l}),
            );
            for (path, part) in paths.iter().zip([(2, 1), (1, 2)]) {
                w.import(id, &[part], path, How::ByHand);
            }
        }
        let p = look(&r, show).await;
        assert_eq!(code_of(&p, 2), (false, differs), "{p:?}");
        if !other {
            assert_eq!(code_of(&p, 1), (false, differs), "{p:?}");
            assert!(delete(&r, show, |_| true).await.is_err());
            assert!(there(&paths[0]) && r.changes().is_empty());
            continue;
        }
        // What surely is of season 1 can go, and the rest is named before and after.
        assert_eq!(code_of(&p, 1), (true, None), "{p:?}");
        let named = |l: &[engine_requests::Stay]| {
            l.iter()
                .any(|s| name.ends_with(&s.name) && s.code() == DeleteCode::FileSeasonDiffers)
        };
        let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
        assert!(!done.done && !done.item_gone, "{done:?}");
        assert_eq!(done.code, Some(DeleteCode::VersionLeft), "{done:?}");
        assert!(named(&done.stays), "{done:?}");
        assert!(there(&paths[0]) && !there(&paths[1]));
    }
}

/// What the made Sonarr answers for a path it reads nothing in.
fn no_episode() -> (u16, Value) {
    (200, json!({"title": "x"}))
}

fn reads(season: u32) -> (u16, Value) {
    let info = json!({"seasonNumber": season, "episodeNumbers": [1], "absoluteEpisodeNumbers": [], "fullSeason": false});
    (200, json!({"title": "x", "parsedEpisodeInfo": info}))
}

/// Only pictures and music, and only by a clear "nothing" in a look in which Sonarr does read a file of its own.
#[tokio::test]
async fn a_picture_sonarr_clearly_reads_nothing_in_is_left_out() {
    const FILES: [&str; 8] = [
        "logo.png",
        "theme.mp3",
        "Season 2/cover.jpg",
        "Season 2/German.srt",
        "Season 2/notes.nfo",
        "Season 2/notes.xyz",
        "Bonus/Pilot.srt",
        "tvshow.nfo-orig",
    ];
    type Says = fn(&str) -> (u16, Value);
    let cases: [(&str, Says, bool); 8] = [
        (
            "nothing",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    no_episode()
                }
            },
            true,
        ),
        ("nothing, not even in its own", |_| no_episode(), false),
        (
            "its own fails",
            |p| {
                if p.ends_with(".mkv") {
                    (500, json!({}))
                } else {
                    no_episode()
                }
            },
            false,
        ),
        (
            "empty",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (200, json!({}))
                }
            },
            false,
        ),
        (
            "no object",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (200, json!([]))
                }
            },
            false,
        ),
        (
            "an old answer",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (200, json!({"title": "y", "customFormatScore": 0}))
                }
            },
            false,
        ),
        (
            "null",
            |p| {
                if p.ends_with(".mkv") {
                    reads(1)
                } else {
                    (200, json!({"title": "x", "parsedEpisodeInfo": null}))
                }
            },
            false,
        ),
        (
            "a day",
            |p| {
                if p.ends_with(".mkv") {
                    return reads(1);
                }
                let info = json!({"seasonNumber": 0, "episodeNumbers": [], "absoluteEpisodeNumbers": [], "fullSeason": false, "isDaily": true});
                (200, json!({"title": "x", "parsedEpisodeInfo": info}))
            },
            false,
        ),
    ];
    for (name, says, left_out) in cases {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        for n in FILES {
            put(&d.root.join("Show").join(n));
        }
        r.world.lock().unwrap().on_parse = Some(Box::new(says));
        let p = look(&r, show).await;
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        let has = |n: &str| one.list.iter().any(|x| x.path == n && x.needs_tick);
        for n in &FILES[..3] {
            assert_eq!(has(n), !left_out, "{name} {n}: {one:?}");
        }
        for n in &FILES[3..] {
            assert!(has(n), "{name} {n}: {one:?}");
        }
        let done = delete_ticked(&r, show, |x| x.season == Some(1)).await;
        assert!(done.unwrap().done && !there(&paths[0]), "{name}");
        for n in FILES {
            assert!(d.root.join("Show").join(n).exists(), "{name} {n}");
        }
    }
}

/// A special is found by its title, and `/parse` knows none: with the specials a picture needs its tick whatever Sonarr says.
#[tokio::test]
async fn with_the_specials_a_picture_is_never_left_out() {
    let r = rig();
    let names = [0, 1].map(|n| (n, format!("Show/Season {n}/Show S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    put(&d.root.join("Show/Making of.jpg"));
    let p = look(&r, show).await;
    let of = |n| {
        let one = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
        one.list.iter().any(|x| x.path == "Making of.jpg")
    };
    assert_eq!((of(0), of(1)), (true, false), "{p:?}");
}

/// Sonarr says that it reads nothing and takes the picture all the same, a moment later: the answer names it as one that was not listed.
#[tokio::test]
async fn what_a_lying_sonarr_takes_is_named() {
    // Left out for reading nothing.
    for name in ["Season 2/cover.jpg", "poster.jpg", "extras/Bloopers.srt"] {
        lies_about(name).await;
    }
}

async fn lies_about(name: &str) {
    let r = rig();
    // The season is in the names: without one, a file is not said to be of the video beside it.
    let names = [1, 2, 3].map(|n| (n, format!("Show/Season {n}/Show S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    let file = d.root.join("Show").join(name);
    put(&file);
    let taken = file.clone();
    {
        let mut w = r.world.lock().unwrap();
        w.on_parse = Some(Box::new(|p| {
            if p.ends_with(".mkv") && !p.contains("-trailer") {
                reads(1)
            } else {
                no_episode()
            }
        }));
        w.on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p).unwrap();
            let taken = taken.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(700));
                let _ = std::fs::remove_file(taken);
            });
        }));
    }
    // One without a file from the start must not end the look too early.
    std::fs::create_dir_all(d.root.join("Show/Season 2/Show S02E01.trickplay")).unwrap();
    assert_eq!(in_list(&look(&r, show).await, 1, name), None, "{name}");
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(!file.exists());
    let l: Vec<&str> = (done.gone.iter().filter(|x| !x.listed))
        .map(|x| x.path.as_str())
        .collect();
    assert_eq!(l, [name], "{done:?}");
}

/// Right before each file it is asked again: another answer by then, or none, stops the delete.
#[tokio::test]
async fn what_was_left_out_is_asked_again_before_every_file() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    // Left out because it reads nothing, or because it reads another season: neither is taken from the first look.
    for (fails, name) in [false, true]
        .into_iter()
        .flat_map(|f| [(f, "logo.png"), (f, "extras/Pilot.srt")])
    {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        put(&d.root.join("Show").join(name));
        let began = Arc::new(AtomicBool::new(false));
        {
            let mut w = r.world.lock().unwrap();
            let seen = Arc::clone(&began);
            w.on_parse = Some(Box::new(move |p| {
                match (p.ends_with(".mkv"), seen.load(Ordering::SeqCst)) {
                    (true, _) => reads(1),
                    (_, false) if name == "logo.png" => no_episode(),
                    (_, false) => reads(3),
                    _ if fails => (500, json!({})),
                    _ => reads(2),
                }
            }));
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                began.store(true, Ordering::SeqCst);
            }));
        }
        let done = delete(&r, show, |x| x.season != Some(3)).await.unwrap();
        assert!(!done.done && !there(&paths[0]) && there(&paths[1]));
        assert_eq!(done.parts[1].why.code, Some(DeleteCode::ListChanged));
    }
}

/// Sonarr deletes by its own records, and does not tell them: a subtitle stays with its video when the episode gets another number. So that it
/// reads another season in a name leaves nothing out, whatever it reads in its own file, and no file goes that was not listed.
#[tokio::test]
async fn a_file_read_as_another_season_can_be_kept_with_this_one() {
    type Says = fn(&str) -> (u16, Value);
    let right: Says = |p| {
        if p.ends_with(".mkv") {
            reads(1)
        } else {
            reads(2)
        }
    };
    let fails: Says = |p| {
        if p.ends_with(".mkv") {
            (500, json!({}))
        } else {
            reads(2)
        }
    };
    let blind: Says = |p| {
        if p.ends_with(".mkv") {
            no_episode()
        } else {
            reads(2)
        }
    };
    let wrong: Says = |_| reads(2);
    let names = [
        "Bonus/Pilot.srt",
        "Season 2/Show S02E02 Kommentar.de.srt",
        "Season 2/cover 2x01.jpg",
    ];
    for (says, name) in [right, fails, blind, wrong]
        .into_iter()
        .flat_map(|s| names.map(|n| (s, n)))
    {
        let r = rig();
        let (d, show, paths) = plain_show(&r);
        let file = d.root.join("Show").join(name);
        put(&file);
        {
            let mut w = r.world.lock().unwrap();
            w.on_parse = Some(Box::new(says));
            let kept = file.clone();
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                std::fs::remove_file(&kept).unwrap();
            }));
        }
        let p = look(&r, show).await;
        for season in [1, 2] {
            assert_eq!(
                in_list(&p, season, name),
                Some(true),
                "{name}, season {season}: {p:?}"
            );
        }
        let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
        assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{name}");
        assert!(there(&paths[0]) && file.exists(), "{name}");
        let done = delete_ticked(&r, show, |x| x.season == Some(1))
            .await
            .unwrap();
        assert!(
            done.done && done.gone.iter().all(|x| x.listed),
            "{name}: {done:?}"
        );
        assert!(done.gone.iter().any(|x| x.path == name), "{name}: {done:?}");
    }
}

/// The `season.nfo` of the season itself is named, whatever Sonarr says and whatever else lies in its folder.
#[tokio::test]
async fn the_season_nfo_of_the_season_itself_is_never_left_out() {
    let r = rig();
    let (d, show, _, _) = with_double(&r, "Show - S01E06-S02E06.mkv");
    put(&d.root.join("Show/Season 1/season.nfo"));
    r.world.lock().unwrap().parses = Some(|_| Value::Null);
    let p = look(&r, show).await;
    let of = |n: u32| {
        let one = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
        let l = one.list.iter().filter(|x| x.path == "Season 1/season.nfo");
        l.map(|x| x.needs_tick).collect::<Vec<bool>>()
    };
    assert_eq!(of(1), [false], "{p:?}");
}

/// What belongs to a video Sonarr has on record in another season is not of this one when it reads that season in the name too; without
/// that record the name alone proves nothing.
#[tokio::test]
async fn only_the_record_of_a_video_says_that_a_file_is_of_another_season() {
    let r = rig();
    let names = [1, 2].map(|n| (n, format!("Show/Season {n}/Show - S0{n}E01.mkv")));
    let (d, show, _) = super::checked::show_named(&r, &names);
    for n in [
        "Show - S02E01.de.srt",
        "Show - S02E01-thumb.jpg",
        "Show - S02E05.de.srt",
    ] {
        put(&d.root.join("Show/Season 2").join(n));
    }
    let of = |p: &TitlePreview| -> Vec<String> {
        let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
        one.list.iter().map(|x| x.path.clone()).collect()
    };
    let mine = "Season 1/Show - S01E01.mkv";
    // That Sonarr reads season 2 in the name does not say that it keeps it there.
    let both = [mine, "Season 2/Show - S02E05.de.srt"];
    assert_eq!(of(&look(&r, show).await), both);
    r.world.lock().unwrap().no_parse = true;
    // Without its answer nobody knows, so everything is named, and nothing goes unticked.
    let p = look(&r, show).await;
    let all = [
        mine,
        "Season 2/Show - S02E01-thumb.jpg",
        "Season 2/Show - S02E01.de.srt",
        "Season 2/Show - S02E05.de.srt",
    ];
    assert_eq!(of(&p), all);
    let one = p.parts.iter().find(|x| x.season == Some(1)).unwrap();
    assert!(one.list[1..].iter().all(|x| x.needs_tick), "{p:?}");
}

/// `Season 2/season.nfo`: Sonarr reads nothing in it, so season 1 does not announce it. Its own season does, and no answer is no "nothing".
#[tokio::test]
async fn the_season_nfo_of_another_season_is_left_out_when_sonarr_reads_nothing() {
    for (says, announced) in [(true, false), (false, true)] {
        let r = rig();
        let (d, show, _) = plain_show(&r);
        put(&d.root.join("Show/Season 2/season.nfo"));
        {
            let mut w = r.world.lock().unwrap();
            w.parses = Some(|_| Value::Null);
            w.no_parse = !says;
        }
        let p = look(&r, show).await;
        let of = |n: u32| {
            let one = p.parts.iter().find(|x| x.season == Some(n)).unwrap();
            let l = one.list.iter().filter(|x| x.path == "Season 2/season.nfo");
            l.map(|x| x.needs_tick).collect::<Vec<bool>>()
        };
        assert_eq!(of(1).len(), usize::from(announced), "{p:?}");
        assert_eq!(of(2), [false], "{p:?}");
        assert!(!of(1).contains(&true), "{p:?}");
    }
}

/// Seasons 1 to 3 as most people have them, with these files beside.
fn show_with(r: &Rig, names: &[&str]) -> (Disk, Id, Vec<String>) {
    let of = [1, 2, 3].map(|n| (n, format!("Show/Season 0{n}/Show S0{n}E01.mkv")));
    let (d, show, paths) = super::checked::show_named(r, &of);
    for n in names {
        put(&d.root.join("Show").join(n));
    }
    (d, show, paths)
}

const SEASON_PICTURES: [&str; 3] = [
    "Season 02/folder.jpg",
    "Season 02/poster.jpg",
    "season02-poster.jpg",
];

/// Three names of pictures stay with their season at a real Sonarr, whatever it reads in them: they cost no tick with another season, but
/// only while it answers for each of them. Everything beside them that is called alike goes on costing one.
#[tokio::test]
async fn the_pictures_of_another_season_cost_no_tick_while_sonarr_answers() {
    type Says = fn(&str) -> (u16, Value);
    fn own(p: &str) -> bool {
        p.ends_with(".mkv")
    }
    const ALIKE: [&str; 5] = [
        "Season 02/banner.jpg",
        "Season 02/poster.de.srt",
        "Season 02/poster2.jpg",
        "season02-banner.jpg",
        "season02-fanart.jpg",
    ];
    let first: Says = |_| reads(1);
    let second: Says = |p| if own(p) { reads(1) } else { reads(2) };
    let fails: Says = |p| if own(p) { reads(1) } else { (500, json!({})) };
    let another: Says = |p| {
        if own(p) {
            reads(1)
        } else {
            (200, json!({"title": "another", "customFormatScore": 0}))
        }
    };
    let blind: Says = |p| if own(p) { (500, json!({})) } else { reads(2) };
    for (name, says, free) in [
        ("season 1", first, true),
        ("season 2", second, true),
        ("fails", fails, false),
        ("the answer to another question", another, false),
        ("nothing about its own", blind, false),
    ] {
        let r = rig();
        let all: Vec<&str> = SEASON_PICTURES.into_iter().chain(ALIKE).collect();
        let (d, show, paths) = show_with(&r, &all);
        r.world.lock().unwrap().on_parse = Some(Box::new(says));
        let p = look(&r, show).await;
        for n in SEASON_PICTURES {
            let want = (!free).then_some(true);
            assert_eq!(in_list(&p, 1, n), want, "{name}, {n}: {p:?}");
        }
        for n in ALIKE {
            assert_eq!(in_list(&p, 1, n), Some(true), "{name}, {n}: {p:?}");
        }
        let done = delete_ticked(&r, show, |x| x.season == Some(1))
            .await
            .unwrap();
        assert!(done.done && !there(&paths[0]), "{name}: {done:?}");
        assert!(
            all.iter().all(|n| d.root.join("Show").join(n).exists()),
            "{name}"
        );
    }
}

/// One that goes all the same is named in the answer, as one that was not listed.
#[tokio::test]
async fn a_picture_of_another_season_that_went_all_the_same_is_named() {
    for name in SEASON_PICTURES {
        let r = rig();
        let (d, show, _) = show_with(&r, &[name]);
        let file = d.root.join("Show").join(name);
        {
            let mut w = r.world.lock().unwrap();
            w.on_parse = Some(Box::new(|_| reads(1)));
            let taken = file.clone();
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                let taken = taken.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                    let _ = std::fs::remove_file(taken);
                });
            }));
        }
        let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
        assert!(!file.exists());
        let l: Vec<_> = done.gone.iter().filter(|x| !x.listed).collect();
        assert!(l.len() == 1 && l[0].path == name, "{name}: {done:?}");
    }
}

/// No answer about it right before the second file: it is something new, and nothing more goes.
#[tokio::test]
async fn the_answer_about_a_picture_is_never_an_old_one() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    for (name, season) in SEASON_PICTURES.into_iter().flat_map(|n| [(n, 1), (n, 2)]) {
        let r = rig();
        let (d, show, paths) = show_with(&r, &[name]);
        let began = Arc::new(AtomicBool::new(false));
        {
            let mut w = r.world.lock().unwrap();
            let seen = Arc::clone(&began);
            w.on_parse = Some(Box::new(move |p| {
                match (p.ends_with(".mkv"), seen.load(Ordering::SeqCst)) {
                    (true, _) => reads(if p.contains("S01") { 1 } else { 3 }),
                    (_, false) => reads(season),
                    _ => (500, json!({})),
                }
            }));
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                began.store(true, Ordering::SeqCst);
            }));
        }
        let done = delete(&r, show, |x| x.season != Some(2)).await.unwrap();
        assert!(
            !done.done && !there(&paths[0]) && there(&paths[2]),
            "{name}: {done:?}"
        );
        assert!(
            done.parts
                .iter()
                .any(|x| x.why.code == Some(DeleteCode::ListChanged)),
            "{name}: {done:?}"
        );
        assert!(d.root.join("Show").join(name).exists());
    }
}

/// Two numbers in one name, and Sonarr takes the first: it keeps the subtitle of season 2 with season 1. It is in that list with a tick,
/// and in no other but its own. Without an answer nobody knows, and then it is in all of them.
#[tokio::test]
async fn a_companion_read_as_another_season_has_to_be_ticked() {
    for answers in [true, false] {
        let r = rig();
        let names = [
            (1, "Show/Season 1/Show - S01E01.mkv".to_owned()),
            (2, "Show/Season 2/[Grp] Show - 01 (S02E01).mkv".to_owned()),
            (3, "Show/Season 3/Show - S03E01.mkv".to_owned()),
        ];
        let (d, show, paths) = super::checked::show_named(&r, &names);
        let odd = "Season 2/[Grp] Show - 01 (S02E01).de.srt";
        let usual = "Season 3/Show - S03E01.de.srt";
        let along = d.root.join("Show").join(odd);
        for name in [odd, usual] {
            put(&d.root.join("Show").join(name));
        }
        {
            let mut w = r.world.lock().unwrap();
            w.on_parse = Some(Box::new(move |p| match p {
                p if p.ends_with(".srt") && !answers => (500, json!({})),
                p if p.contains("S03") => reads(3),
                _ => reads(1),
            }));
            let first = paths[0].clone();
            w.on_delete = Some(Box::new(move |p| {
                std::fs::remove_file(p).unwrap();
                if p == first {
                    let _ = std::fs::remove_file(&along);
                }
            }));
        }
        let p = look(&r, show).await;
        let of = |n: u32, name: &str| in_list(&p, n, name);
        let unknown = (!answers).then_some(true);
        assert_eq!(
            [1, 2, 3].map(|n| of(n, odd)),
            [Some(true), Some(false), unknown]
        );
        assert_eq!(
            [1, 2, 3].map(|n| of(n, usual)),
            [unknown, unknown, Some(false)]
        );
        // Without the tick nothing goes.
        let refused = delete(&r, show, |x| x.season == Some(1)).await;
        assert!(refused.is_err(), "{refused:?}");
        assert!(paths.iter().all(|p| there(p)) && d.root.join("Show").join(odd).exists());
        let done = delete_ticked(&r, show, |x| x.season == Some(1))
            .await
            .unwrap();
        assert!(done.done && done.gone.iter().all(|x| x.listed), "{done:?}");
        assert!(!there(&paths[0]) && there(&paths[1]) && there(&paths[2]));
    }
}

/// A big show costs a question for each companion with every look, never one for each of them before every file.
#[tokio::test]
async fn companions_are_not_asked_about_again_before_every_file() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let r = rig();
    let names = [1, 2, 3].map(|n| (n, format!("Show/Season {n}/Show - S0{n}E01.mkv")));
    let (d, show, paths) = super::checked::show_named(&r, &names);
    for path in &paths {
        let stem = path.strip_suffix(".mkv").unwrap();
        for (a, b) in ('a'..='j').flat_map(|a| ('a'..='j').map(move |b| (a, b))) {
            put(Path::new(&format!("{stem}.{a}{b}.srt")));
        }
    }
    let asked = Arc::new(AtomicUsize::new(0));
    {
        let mut w = r.world.lock().unwrap();
        let asked = Arc::clone(&asked);
        w.on_parse = Some(Box::new(move |p| {
            asked.fetch_add(usize::from(p.ends_with(".srt")), Ordering::SeqCst);
            let season = (1..=9).find(|n| p.contains(&format!("S0{n}E")));
            reads(season.unwrap())
        }));
    }
    let p = look(&r, show).await;
    let many = asked.swap(0, Ordering::SeqCst);
    assert_eq!(many, paths.len() * 100);
    // Not one of another season. Nobody knows what `.ac.srt` is, so in its own season it needs a tick.
    for x in &p.parts {
        let own = format!("Season {}/", x.season.unwrap());
        assert!(x.list.iter().all(|l| l.path.starts_with(&own)), "{x:?}");
        assert_eq!(x.list.len(), 101);
    }
    let done = delete_ticked(&r, show, |x| x.season == Some(1))
        .await
        .unwrap();
    assert!(done.done, "{done:?}");
    // The preview that is confirmed, and the look before the first file.
    let more = asked.load(Ordering::SeqCst);
    assert!(more <= many * 3, "{more} questions, {many} a look");
    drop(d);
}
