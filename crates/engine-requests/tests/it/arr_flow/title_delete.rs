//! Deleting a title of the library, on a real disk: what goes is really gone, everything else is really still there. The made
//! Radarr and Sonarr see the same paths as the library here; other roots are covered by `the_service_sees_the_files_elsewhere`.

use std::path::Path;

use engine_requests::{DeleteCode, Listed, PartView, Refusal, Sight, TitleDeleted, TitlePreview};

use super::arr_delete::{Disk, raw, sql, there, uid};
use super::*;

mod asked;
mod checked;
mod gone_before;
mod list;
mod pruefer_c;
mod pruefer_e;
mod pruefer_f;
mod pruefer_g;
mod pruefer_h;
mod random;
mod review;
mod still_to_come;

const UHD: &str = "http://192.168.1.6:7878";

/// Everything released but deleting a title.
const SHUT: Released = Released {
    delete_title: false,
    ..OPEN
};

/// An administrator without limits.
fn no_limits() -> Sight {
    Arc::new(|_| Ok(Vec::new()))
}

fn film_in(w: &mut World, path: &str) -> i64 {
    let n = w.add(
        "movie",
        json!({"tmdbId": 603, "title": "Film", "monitored": true}),
    );
    w.import(n, &[(0, 0)], path, How::ByHand);
    n
}

fn show_in(w: &mut World, seasons: &[(u32, &str)]) -> i64 {
    let l: Vec<Value> = seasons
        .iter()
        .map(|(n, _)| json!({"seasonNumber": n, "monitored": true}))
        .collect();
    let id = w.add(
        "series",
        json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": l}),
    );
    for (n, path) in seasons {
        w.import(id, &[(*n, 1)], path, How::ByHand);
    }
    id
}

/// A second service of the kind, for 4K, with a world of its own.
fn uhd(r: &Rig, kind: ArrKind) -> Shared {
    let w = Shared::default();
    w.lock().unwrap().key = KEY.into();
    r.world
        .lock()
        .unwrap()
        .at
        .insert(UHD.into(), Arc::clone(&w));
    let mut i = input(kind, true, KEY);
    i.url = UHD.into();
    i.name = "4K".into();
    r.svc.arr_create(&r.admin, i).unwrap();
    w
}

async fn look(r: &Rig, item: Id) -> TitlePreview {
    r.svc
        .preview_title(&r.admin, item, &no_limits())
        .await
        .unwrap()
}

/// What goes when these parts go, each file once: with `needs_tick` only when none of them lists it without.
fn listed(p: &TitlePreview, parts: &[String]) -> Vec<Listed> {
    let mut out: BTreeMap<String, Listed> = BTreeMap::new();
    let all = |of: &Vec<String>| of.iter().all(|id| parts.contains(id));
    for x in p
        .parts
        .iter()
        .filter(|x| parts.contains(&x.id))
        .flat_map(|x| &x.list)
    {
        if x.only_with.as_ref().is_none_or(all) {
            let one = out.entry(x.id.clone()).or_insert_with(|| x.clone());
            one.needs_tick &= x.needs_tick;
        }
    }
    let mut l: Vec<Listed> = out.into_values().collect();
    l.sort_by(|a, b| a.path.cmp(&b.path));
    l
}

fn everything(p: &TitlePreview, parts: &[String]) -> Vec<String> {
    listed(p, parts).into_iter().map(|x| x.id).collect()
}

/// The paths of the files somebody has to tick when all parts go.
fn to_tick(p: &TitlePreview) -> Vec<String> {
    let all: Vec<String> = p.parts.iter().map(|x| x.id.clone()).collect();
    let l = listed(p, &all).into_iter().filter(|x| x.needs_tick);
    l.map(|x| x.path).collect()
}

/// Without its tick nothing went, and with it only what was named goes.
async fn goes_only_with_its_tick(r: &Rig, item: Id, pick: impl Fn(&PartView) -> bool, of: &str) {
    let p = look(r, item).await;
    let l = to_tick(&p);
    assert!(l.iter().any(|x| x == of), "{of} is not to be ticked: {p:?}");
    let no = delete(r, item, &pick).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::ListUnconfirmed, "{of}");
    assert!(r.changes().is_empty(), "{of}: {:?}", r.changes());
    let done = delete_ticked(r, item, &pick).await.unwrap();
    assert!(done.gone.iter().all(|x| x.listed), "{of}: {done:?}");
}

/// Somebody who reads nothing: the button alone, without a single tick in the list.
async fn delete(
    r: &Rig,
    item: Id,
    pick: impl Fn(&PartView) -> bool,
) -> Result<TitleDeleted, Refusal> {
    delete_with(r, item, pick, |_| false).await
}

/// With a tick at everything that needs one.
async fn delete_ticked(
    r: &Rig,
    item: Id,
    pick: impl Fn(&PartView) -> bool,
) -> Result<TitleDeleted, Refusal> {
    delete_with(r, item, pick, |_| true).await
}

async fn delete_with(
    r: &Rig,
    item: Id,
    pick: impl Fn(&PartView) -> bool,
    tick: impl Fn(&Listed) -> bool,
) -> Result<TitleDeleted, Refusal> {
    let p = look(r, item).await;
    let ids: Vec<String> = (p.parts.iter())
        .filter(|x| pick(x))
        .map(|x| x.id.clone())
        .collect();
    let files = listed(&p, &ids).into_iter();
    let files: Vec<String> = files
        .filter(|x| !x.needs_tick || tick(x))
        .map(|x| x.id)
        .collect();
    r.svc
        .delete_title(&r.admin, item, &p.fingerprint, &ids, &files, &no_limits())
        .await
}

fn code(e: Refusal) -> DeleteCode {
    match e {
        Refusal::Said(s) => s.code,
        Refusal::Engine(e) => panic!("{e:?}"),
    }
}

fn show_id(r: &Rig) -> Id {
    r.store
        .library_item(RequestKind::Tv, 95_396)
        .unwrap()
        .unwrap()
}

/// A film in the library and in Radarr that nobody asked for here.
fn plain_film(r: &Rig) -> (Disk, Id, String) {
    let d = Disk::new(r);
    let film = d.film(r);
    let path = d.file(r, film, "Film (1999)/Film.mkv", 1920);
    film_in(&mut r.world.lock().unwrap(), &path);
    (d, film, path)
}

/// Seasons 1 to 3, the same.
fn plain_show(r: &Rig) -> (Disk, Id, Vec<String>) {
    let d = Disk::new(r);
    let paths = d.show(r, &[1, 2, 3]);
    let l: Vec<(u32, &str)> = (1..).zip(paths.iter().map(String::as_str)).collect();
    show_in(&mut r.world.lock().unwrap(), &l);
    (d, show_id(r), paths)
}

#[tokio::test]
async fn a_film_nobody_asked_for_goes_with_everything_and_can_be_asked_for_again() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let p = look(&r, film).await;
    assert!(p.possible && !p.running, "{p:?}");
    let [one] = p.parts.as_slice() else {
        panic!("{p:?}");
    };
    assert_eq!((one.files, one.bytes, one.requests), (1, 1920, 0));
    assert_eq!((one.quality, one.way), ("hd", Some("radarr")));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    assert_eq!((done.parts[0].files, done.parts[0].left), (1, 0));
    assert!(!there(&path));
    assert!(!r.store.movie_in_library(603).unwrap());
    {
        let w = r.world.lock().unwrap();
        assert!(w.movies[&1]["monitored"] == false, "the entry stays");
        assert!(w.files.is_empty());
    }
    let q = r.film(603);
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Processing);
    assert_eq!(r.world.lock().unwrap().movies[&1]["monitored"], true);
}

#[tokio::test]
async fn the_service_sees_the_files_elsewhere() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    {
        let mut w = r.world.lock().unwrap();
        film_in(&mut w, &path);
        let root = d.root.to_str().unwrap().to_owned();
        let other = path.replace(&root, "/data/media");
        w.files[0]["path"] = json!(other);
        w.movies.get_mut(&1).unwrap()["path"] = json!("/data/media/Film (1999)");
        w.on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p.replace("/data/media", &root)).unwrap();
        }));
    }
    assert!(delete(&r, film, |_| true).await.unwrap().done);
    assert!(!there(&path));
}

// ---- the right title ----

#[tokio::test]
async fn a_radarr_set_up_anew_whose_number_means_another_title_deletes_nothing() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let p = look(&r, film).await;
    let ids = [p.parts[0].id.clone()];
    r.world.lock().unwrap().movies.get_mut(&1).unwrap()["tmdbId"] = json!(77);
    let no = r
        .svc
        .delete_title(
            &r.admin,
            film,
            &p.fingerprint,
            &ids,
            &everything(&p, &ids),
            &no_limits(),
        )
        .await;
    assert_eq!(code(no.unwrap_err()), DeleteCode::DeleteChanged);
    // Anew and with the film in it again under the same number: still not what the person saw.
    {
        let mut w = r.world.lock().unwrap();
        w.movies.get_mut(&1).unwrap()["tmdbId"] = json!(603);
        w.setup = 1;
    }
    let no = r
        .svc
        .delete_title(
            &r.admin,
            film,
            &p.fingerprint,
            &ids,
            &everything(&p, &ids),
            &no_limits(),
        )
        .await;
    assert_eq!(code(no.unwrap_err()), DeleteCode::DeleteChanged);
    assert!(there(&path) && r.changes().is_empty(), "{:?}", r.changes());
}

#[tokio::test]
async fn a_number_that_means_another_title_in_the_middle_deletes_nothing() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().after_quiet = Some(Box::new(|w| {
        w.movies.get_mut(&1).unwrap()["tmdbId"] = json!(77);
    }));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!done.done && !done.item_gone, "{done:?}");
    assert_eq!(done.parts[0].left, 1);
    assert!(there(&path) && r.store.movie_in_library(603).unwrap());
    assert!(!r.changes().iter().any(|c| c.starts_with("DELETE")));
}

#[tokio::test]
async fn a_file_that_does_not_match_the_library_stays() {
    for (what, want) in [
        ("size", DeleteCode::FileNotInLibrary),
        ("name", DeleteCode::FileNotInLibrary),
        ("disk", DeleteCode::FileChanged),
        ("twice", DeleteCode::FileAmbiguous),
    ] {
        let r = rig();
        let (d, film, path) = plain_film(&r);
        match what {
            "size" => r.world.lock().unwrap().files[0]["size"] = json!(5),
            "name" => {
                r.world.lock().unwrap().files[0]["path"] = json!(path.replace("Film.mkv", "F.mkv"));
            }
            "disk" => std::fs::write(&path, "another one").unwrap(),
            _ => drop(d.file(&r, film, "Copy/Film (1999)/Film.mkv", 1920)),
        }
        let p = look(&r, film).await;
        let part = p.parts.iter().find(|x| x.service.is_some()).unwrap();
        assert_eq!(
            (part.possible, part.why.code),
            (false, Some(want)),
            "{what}: {p:?}"
        );
        let no = delete(&r, film, |x| x.service.is_some()).await;
        assert_eq!(code(no.unwrap_err()), want, "{what}");
        assert!(there(&path) && r.changes().is_empty());
    }
}

#[tokio::test]
async fn a_file_two_services_have_stays() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    let other = uhd(&r, ArrKind::Radarr);
    film_in(&mut other.lock().unwrap(), &path);
    let p = look(&r, film).await;
    assert!(!p.possible, "{p:?}");
    assert_eq!(p.why.code, Some(DeleteCode::FileTwoServices));
    // One that says nothing might have it too.
    other.lock().unwrap().down = true;
    let p = look(&r, film).await;
    assert_eq!(
        (p.possible, p.why.code),
        (false, Some(DeleteCode::ServiceSilent))
    );
}

// ---- what is not the title's ----

#[tokio::test]
async fn in_a_folder_with_other_films_only_the_files_of_the_title_go() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    let path = d.file(&r, film, "Films/Film.mkv", 1920);
    let theirs = d.file(&r, other, "Films/Other.mkv", 1280);
    std::fs::write(d.root.join("Films/Urlaub.mkv"), "x").unwrap();
    {
        let mut w = r.world.lock().unwrap();
        film_in(&mut w, &path);
        let n = w.add("movie", json!({"tmdbId": 604, "monitored": true}));
        w.import(n, &[(0, 0)], &theirs, How::ByHand);
        w.extras = Some(vec![]);
    }
    let p = look(&r, film).await;
    let stays: Vec<_> = p.parts[0]
        .stays
        .iter()
        .map(|s| (s.name.as_str(), s.code()))
        .collect();
    assert_eq!(
        stays,
        [
            ("Other.mkv", DeleteCode::OtherTitle),
            ("Urlaub.mkv", DeleteCode::Foreign)
        ]
    );
    let done = delete(&r, film, |_| true).await.unwrap();
    // Each of them may be the film under another name.
    assert_eq!(done.code, Some(DeleteCode::VersionLeft), "{done:?}");
    assert!(!done.done && done.stays.len() == 2, "{done:?}");
    assert!(!there(&path) && there(&theirs) && d.root.join("Films/Urlaub.mkv").exists());
    assert!(r.store.movie_in_library(604).unwrap());
    let w = r.world.lock().unwrap();
    assert_eq!(
        (w.files.len(), &w.movies[&2]["monitored"]),
        (1, &json!(true))
    );
}

/// Radarr deletes the subtitles it keeps with a film. One that is not surely the film's goes only with a tick of its own.
#[tokio::test]
async fn a_strange_file_the_service_would_take_along_needs_a_tick() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let at = |n: &str| d.root.join("Film (1999)").join(n);
    for n in ["Film.de.srt", "Urlaub.srt", "poster.jpg"] {
        std::fs::write(at(n), "x").unwrap();
    }
    let id = r.world.lock().unwrap().files[0]["id"].clone();
    let kept = |names: &[&str]| {
        let row = |n: &&str| json!({"movieId": 1, "movieFileId": id, "relativePath": n});
        Some(names.iter().map(row).collect::<Vec<Value>>())
    };
    // With its next look into the folder Radarr has it, whatever it says now.
    let both = kept(&["Film.de.srt", "Urlaub.srt"]);
    for keeps in [both, None, kept(&["Film.de.srt"]), Some(vec![])] {
        r.world.lock().unwrap().extras = keeps;
        let p = look(&r, film).await;
        assert_eq!(to_tick(&p), ["Urlaub.srt"], "{p:?}");
        let no = delete(&r, film, |_| true).await.unwrap_err();
        assert_eq!(code(no), DeleteCode::ListUnconfirmed);
    }
    assert!(there(&path) && r.changes().is_empty());
    // Somebody puts it elsewhere.
    std::fs::remove_file(at("Urlaub.srt")).unwrap();
    r.world.lock().unwrap().extras = kept(&["Film.de.srt", "poster.jpg"]);
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
    // The made service takes only the film; what it left behind is named.
    let left: Vec<_> = done.left.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(left, ["Film.de.srt", "poster.jpg"]);
    let gone: Vec<_> = done
        .gone
        .iter()
        .map(|x| (x.path.as_str(), x.listed))
        .collect();
    assert_eq!(gone, [("Film.mkv", true)]);
    assert!(done.stays.is_empty(), "{done:?}");
}

// ---- normal and 4K ----

/// The film in both versions, each with its service, a download and a request.
async fn both_versions(r: &Rig) -> (Disk, Id, [String; 2], Shared, [Id; 2]) {
    let four = uhd(r, ArrKind::Radarr);
    let d = Disk::new(r);
    let film = d.film(r);
    let hd = d.file(r, film, "HD/Film (1999)/Film.mkv", 1920);
    let k4 = d.file(r, film, "4K/Film (1999)/Film.mkv", 3840);
    film_in(&mut r.world.lock().unwrap(), &hd);
    film_in(&mut four.lock().unwrap(), &k4);
    let asked = [r.film_in(false).id, r.film_in(true).id];
    let (a, b) = (service_of(r, false), service_of(r, true));
    for (q, s) in asked.into_iter().zip([a, b]) {
        let (q, s) = (raw(q), raw(s));
        sql(r, move |c| {
            c.execute(
                "UPDATE request SET state = 'processing', arr_id = 1, arr_service_id = ?2 WHERE id = ?1",
                rusqlite::params![q, s],
            )
            .unwrap();
        });
    }
    for w in [&r.world, &four] {
        w.lock().unwrap().queue = vec![
            json!({"id": 5, "movieId": 1, "title": "Better", "downloadId": "D", "size": 10, "sizeleft": 5}),
        ];
    }
    (d, film, [hd, k4], four, asked)
}

fn service_of(r: &Rig, is_4k: bool) -> Id {
    let all = r.svc.arr_list(&r.admin).unwrap();
    let mut l = all.iter().filter(|s| s.kind == ArrKind::Radarr);
    l.find(|s| s.is_4k == is_4k).unwrap().id.parse().unwrap()
}

#[tokio::test]
async fn only_the_chosen_version_goes_whichever_it_is() {
    for uhd in [true, false] {
        let r = rig();
        let (_d, film, files, four, asked) = both_versions(&r).await;
        let p = look(&r, film).await;
        let l: Vec<_> = p
            .parts
            .iter()
            .map(|x| (x.quality, x.picture, x.files, x.requests))
            .collect();
        assert_eq!(l, [("hd", Some("hd"), 1, 1), ("4k", Some("4k"), 1, 1)]);
        let (gone, stays) = (usize::from(uhd), usize::from(!uhd));
        let done = delete(&r, film, |x| (x.quality == "4k") == uhd)
            .await
            .unwrap();
        assert!(done.done && !done.item_gone, "{done:?}");
        assert_eq!((done.requests, done.downloads), (1, 1));
        assert!(!there(&files[gone]) && there(&files[stays]));
        assert!(r.svc.get(&r.admin, asked[gone]).is_err());
        assert!(r.svc.get(&r.admin, asked[stays]).is_ok());
        let worlds = [&r.world, &four];
        for (i, w) in worlds.into_iter().enumerate() {
            let w = w.lock().unwrap();
            let touched = i == gone;
            assert_eq!(
                w.movies[&1]["monitored"],
                json!(!touched),
                "4k {uhd}, service {i}"
            );
            assert_eq!(w.queue.is_empty(), touched);
            assert_eq!(w.files.is_empty(), touched);
            assert!(touched || w.changes.is_empty(), "{:?}", w.changes);
        }
        assert!(r.store.movie_in_library(603).unwrap());
    }
}

#[tokio::test]
async fn both_versions_go_when_both_are_chosen() {
    let r = rig();
    let (_d, film, files, _four, asked) = both_versions(&r).await;
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    assert_eq!((done.requests, done.downloads, done.parts.len()), (2, 2, 2));
    assert!(!files.iter().any(|f| there(f)));
    assert!(asked.iter().all(|q| r.svc.get(&r.admin, *q).is_err()));
}

// ---- seasons ----

#[tokio::test]
async fn one_of_several_seasons_goes_and_the_others_stay_as_they_are() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let (a, b) = (r.show(&[(1, 2), (2, 2)]), r.show(&[(3, 2)]));
    let p = look(&r, show).await;
    let l: Vec<_> = p
        .parts
        .iter()
        .map(|x| (x.season, x.files, x.episodes, x.requests))
        .collect();
    assert_eq!(
        l,
        [(Some(1), 1, 1, 1), (Some(2), 1, 1, 1), (Some(3), 1, 1, 1)]
    );
    let done = delete(&r, show, |x| x.season == Some(2)).await.unwrap();
    assert!(done.done && !done.item_gone, "{done:?}");
    assert!(there(&paths[0]) && !there(&paths[1]) && there(&paths[2]));
    let left: Vec<u32> = r.get(a.id).seasons.iter().map(|s| s.season).collect();
    assert_eq!(left, [1], "only that part of the request goes");
    assert_eq!(r.get(b.id).seasons.len(), 1);
    {
        let w = r.world.lock().unwrap();
        assert_eq!(w.series[&1]["monitored"], true);
        for s in w.series[&1]["seasons"].as_array().unwrap() {
            assert_eq!(s["monitored"], json!(s["seasonNumber"] != 2));
        }
        for e in w.episodes.values() {
            assert_eq!(e["monitored"], json!(e["seasonNumber"] != 2), "{e}");
        }
    }
    let here = r.store.series_seasons(Some(95_396), None).unwrap().unwrap();
    assert_eq!(here.iter().map(|h| h.season).collect::<Vec<_>>(), [1, 3]);
    // The rest too: nothing of the show is looked for any more.
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    assert!(!paths.iter().any(|p| there(p)));
    assert!(r.svc.get(&r.admin, a.id).is_err() && r.svc.get(&r.admin, b.id).is_err());
    assert_eq!(r.world.lock().unwrap().series[&1]["monitored"], false);
}

#[tokio::test]
async fn a_file_with_episodes_of_two_seasons_goes_only_with_both() {
    let r = rig();
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2]);
    let show = show_id(&r);
    let double = {
        let of = r.store.db().read_blocking(|c| {
            let id: Vec<u8> = c
                .query_row(
                    "SELECT item_id FROM episode WHERE season_number = 1",
                    [],
                    |x| x.get(0),
                )
                .unwrap();
            Ok(id)
        });
        let e = Id::from_bytes(of.unwrap().try_into().unwrap());
        d.file(&r, e, "Show/Season 1/e2.mkv", 1800)
    };
    {
        let mut w = r.world.lock().unwrap();
        show_in(&mut w, &[(1, &paths[0]), (2, &paths[1])]);
        w.import(1, &[(1, 2), (2, 2)], &double, How::ByHand);
    }
    let p = look(&r, show).await;
    for x in &p.parts {
        assert_eq!((x.files, x.stays.len()), (1, 1), "{x:?}");
        assert_eq!(x.stays[0].code(), DeleteCode::OtherSeason);
    }
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done, "{done:?}");
    assert_eq!(
        (done.stays.len(), done.stays[0].name.as_str()),
        (1, "e2.mkv")
    );
    assert!(!there(&paths[0]) && there(&double) && there(&paths[1]));
    // Season 1 is only in the double file now: alone there is nothing to take.
    let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::TiedAlone);
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(
        done.done && done.stays.is_empty() && done.item_gone,
        "{done:?}"
    );
    assert!(!there(&double) && !there(&paths[1]));
}

/// The first episode of season 1 in the library.
fn first_episode(r: &Rig) -> Id {
    let raw = r.store.db().read_blocking(|c| {
        let q = "SELECT item_id FROM episode WHERE season_number = 1";
        let raw: Vec<u8> = c.query_row(q, [], |x| x.get(0)).unwrap();
        Ok(raw)
    });
    Id::from_bytes(raw.unwrap().try_into().unwrap())
}

/// Names of a file in season 1, and whether they speak of season 2 as well.
const NAMES: [(&str, bool); 9] = [
    ("Show - S01E06-S02E03 WEBDL-1080p.mkv", true),
    ("Show.S01E06S02E03.mkv", true),
    ("Show 1x06-2x03.mkv", true),
    ("Show - S01E06E07.mkv", false),
    ("Show - S01E06-E08 1920x1080.mkv", false),
    ("Show - S01E06 - 24x7.mkv", false),
    ("Show - 1x06 - 24x7.mkv", false),
    ("Show - S01E06 - 2x04 in 2001.mkv", false),
    ("Show - S01E06 - Area S2 E51.mkv", false),
];

/// Sonarr and the library both know such a file with its first episode only (seen at a real Sonarr): its name has to do.
#[tokio::test]
async fn a_name_that_speaks_of_two_seasons_keeps_the_file_until_both_are_chosen() {
    for (name, two) in NAMES {
        let r = rig();
        let d = Disk::new(&r);
        let paths = d.show(&r, &[1, 2]);
        let show = show_id(&r);
        let file = d.file(
            &r,
            first_episode(&r),
            &format!("Show/Season 1/{name}"),
            1800,
        );
        {
            let mut w = r.world.lock().unwrap();
            show_in(&mut w, &[(1, &paths[0]), (2, &paths[1])]);
            w.import(1, &[(1, 6)], &file, How::ByHand);
        }
        let q = r.show(&[(1, 2), (2, 2)]);
        let p = look(&r, show).await;
        let named = |x: &PartView| x.stays.iter().any(|s| s.code() == DeleteCode::OtherSeason);
        let said: Vec<bool> = p.parts.iter().map(named).collect();
        assert_eq!(said, [two, two], "{name}: the preview says it: {p:?}");
        let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
        assert!(done.done && !done.item_gone, "{name}: {done:?}");
        let left = [&paths[0], &file, &paths[1]].map(|f| there(f));
        assert_eq!(left, [false, two, true], "{name}");
        // What the answer, Sonarr and the library say of it afterwards.
        assert_eq!(done.parts[0].files, if two { 1 } else { 2 }, "{name}");
        assert_eq!(done.stays.len(), usize::from(two), "{name}: {done:?}");
        assert_eq!(r.world.lock().unwrap().files.len(), 1 + usize::from(two));
        let here = r.store.series_seasons(Some(95_396), None).unwrap().unwrap();
        let here: Vec<u32> = here.iter().map(|h| h.season).collect();
        assert_eq!(here, if two { vec![1, 2] } else { vec![2] }, "{name}");
        let asked: Vec<u32> = r.get(q.id).seasons.iter().map(|s| s.season).collect();
        assert_eq!(asked, [2], "{name}");
        let done = delete(&r, show, |_| true).await.unwrap();
        assert!(done.done && done.item_gone, "{name}: {done:?}");
        assert!(done.stays.is_empty() && !there(&file) && !there(&paths[1]));
    }
}

#[tokio::test]
async fn own_way_a_name_that_speaks_of_two_seasons_keeps_the_file_too() {
    for (name, two) in NAMES {
        let (r, d, show, paths) = own_show(rig());
        let file = d.file(
            &r,
            first_episode(&r),
            &format!("Show/Season 1/{name}"),
            1800,
        );
        let p = look(&r, show).await;
        let named = |x: &PartView| x.stays.iter().any(|s| s.code() == DeleteCode::OtherSeason);
        let said: Vec<bool> = p.parts.iter().map(named).collect();
        assert_eq!(
            said,
            [two, two, false],
            "{name}: the preview says it: {p:?}"
        );
        let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
        assert!(done.done, "{name}: {done:?}");
        assert_eq!(done.stays.len(), usize::from(two), "{name}: {done:?}");
        assert_eq!((there(&paths[0]), there(&file)), (false, two), "{name}");
        let done = delete(&r, show, |_| true).await.unwrap();
        assert!(
            done.done && done.item_gone && !there(&file),
            "{name}: {done:?}"
        );
    }
}

/// The name says another season than Sonarr and the library: nobody knows, so it stays with either one alone.
#[tokio::test]
async fn a_name_that_says_another_season_than_sonarr_keeps_the_file() {
    let r = rig();
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2]);
    let show = show_id(&r);
    let file = d.file(
        &r,
        first_episode(&r),
        "Show/Season 1/Show - S02E05.mkv",
        1800,
    );
    {
        let mut w = r.world.lock().unwrap();
        show_in(&mut w, &[(1, &paths[0]), (2, &paths[1])]);
        w.import(1, &[(1, 6)], &file, How::ByHand);
    }
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && there(&file) && !there(&paths[0]), "{done:?}");
    assert_eq!(done.stays[0].code(), DeleteCode::OtherSeason);
}

// ---- downloads ----

#[tokio::test]
async fn a_download_is_cancelled_and_one_for_more_than_was_chosen_stops_the_delete() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let row = |id: i64, season: u32, d: &str| json!({"id": id, "seriesId": 1, "seasonNumber": season, "title": "Pack", "downloadId": d, "size": 10, "sizeleft": 4});
    r.world.lock().unwrap().queue = vec![row(1, 1, "A"), row(2, 2, "A"), row(3, 3, "B")];
    let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::DownloadOtherSeason);
    assert!(there(&paths[0]) && r.changes().is_empty());
    let done = delete(&r, show, |x| x.season != Some(3)).await.unwrap();
    assert!(done.done && done.downloads == 1, "{done:?}");
    let w = r.world.lock().unwrap();
    assert_eq!((w.queue.len(), &w.queue[0]["id"]), (1, &json!(3)));
}

#[tokio::test]
async fn a_download_that_does_not_stop_leaves_the_files() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    {
        let mut w = r.world.lock().unwrap();
        w.queue = vec![json!({"id": 5, "movieId": 1, "title": "Better", "downloadId": "D"})];
        w.clings = true;
    }
    let done = delete(&r, film, |_| true).await.unwrap();
    assert_eq!(
        done.parts[0].why.code,
        Some(DeleteCode::DownloadStuck),
        "{done:?}"
    );
    assert_eq!(done.code, Some(DeleteCode::DeleteStopped));
    assert!(!done.done && there(&path));
}

#[tokio::test]
async fn a_service_at_work_on_the_title_is_left_alone() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().commands =
        vec![json!({"name": "MoviesSearch", "status": "started", "body": {"movieIds": [1]}})];
    let no = delete(&r, film, |_| true).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::ServiceBusy);
    assert!(there(&path) && r.changes().is_empty());
}

// ---- it breaks off ----

#[tokio::test]
async fn a_service_that_goes_away_halfway_is_told_as_it_is_and_a_second_try_finishes() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let q = r.show(&[(1, 2), (2, 2)]);
    r.world.lock().unwrap().dies = true;
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(!done.done && !done.item_gone, "{done:?}");
    assert_eq!(done.code, Some(DeleteCode::DeleteUnfinished));
    let l: Vec<_> = done
        .parts
        .iter()
        .map(|p| (p.files, p.left, p.why.code))
        .collect();
    let gone = Some(DeleteCode::ServiceGone);
    assert_eq!(l, [(1, 0, None), (0, 1, gone), (0, 1, gone)]);
    assert!(!there(&paths[0]) && there(&paths[1]) && there(&paths[2]));
    let left: Vec<u32> = r.get(q.id).seasons.iter().map(|s| s.season).collect();
    assert_eq!(left, [2]);
    // Nothing is started while it is away.
    let p = look(&r, show).await;
    assert_eq!(
        (p.possible, p.running, p.why.code),
        (false, false, Some(DeleteCode::ServiceSilent))
    );
    {
        let mut w = r.world.lock().unwrap();
        (w.dies, w.down) = (false, false);
    }
    let done = delete(&r, show, |_| true).await.unwrap();
    assert!(done.done && done.item_gone, "{done:?}");
    assert!(!paths.iter().any(|p| there(p)));
    assert!(r.svc.get(&r.admin, q.id).is_err());
}

#[tokio::test]
async fn an_answer_that_is_lost_counts_by_the_disk() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().lost_deletes = true;
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(done.done && !there(&path), "{done:?}");
}

#[tokio::test]
async fn deleted_is_never_said_while_the_file_is_there() {
    let r = rig();
    let (_d, film, path) = plain_film(&r);
    r.world.lock().unwrap().on_delete = Some(Box::new(|_| {}));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!done.done && !done.item_gone, "{done:?}");
    assert_eq!(done.parts[0].why.code, Some(DeleteCode::FileStillThere));
    assert!(there(&path) && r.store.movie_in_library(603).unwrap());
}

#[tokio::test]
async fn a_disk_that_is_not_mounted_proves_nothing() {
    let r = rig();
    let (d, film, path) = plain_film(&r);
    let away = d.root.with_extension("away");
    std::fs::rename(&d.root, &away).unwrap();
    std::fs::create_dir(&d.root).unwrap();
    let p = look(&r, film).await;
    assert_eq!(
        (p.possible, p.why.code),
        (false, Some(DeleteCode::FileNotSeen))
    );
    std::fs::remove_dir(&d.root).unwrap();
    std::fs::rename(&away, &d.root).unwrap();
    // It goes in the very moment the service deletes.
    let (root, to) = (d.root.clone(), away.clone());
    r.world.lock().unwrap().on_delete = Some(Box::new(move |_| {
        std::fs::rename(&root, &to).unwrap();
        std::fs::create_dir(&root).unwrap();
    }));
    let done = delete(&r, film, |_| true).await.unwrap();
    assert_eq!(
        done.parts[0].why.code,
        Some(DeleteCode::FileNotSeen),
        "{done:?}"
    );
    assert!(!done.done && r.store.movie_in_library(603).unwrap());
    std::fs::remove_dir(&d.root).unwrap();
    std::fs::rename(&away, &d.root).unwrap();
    assert!(there(&path));
}

// ---- who, and how often ----

#[tokio::test]
async fn requests_of_everybody_go_and_a_declined_one_stays() {
    let r = rig();
    let (_d, show, _) = plain_show(&r);
    // Asked for again after a no: only then it is another request.
    let mut all: Vec<Id> = Vec::new();
    for _ in 0..3 {
        all.push(r.show(&[(1, 2)]).id);
        sql(&r, |c| {
            c.execute("UPDATE request SET state = 'declined'", [])
                .unwrap();
        });
    }
    assert!(all[0] != all[1] && all[1] != all[2]);
    let (failed, declined, somebody) = (raw(all[0]), raw(all[1]), raw(uid()));
    let other = raw(all[2]);
    sql(&r, move |c| {
        let set = |s: &str, id: &[u8]| {
            c.execute(
                "UPDATE request SET state = ?1 WHERE id = ?2",
                rusqlite::params![s, id],
            )
            .unwrap();
        };
        set("failed", &failed);
        set("declined", &declined);
        set("available", &other);
        c.execute(
            "UPDATE request SET user_id = ?1 WHERE id = ?2",
            rusqlite::params![somebody, other],
        )
        .unwrap();
    });
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done && done.requests == 2, "{done:?}");
    let left: Vec<bool> = all
        .iter()
        .map(|q| r.svc.get(&r.admin, *q).is_ok())
        .collect();
    assert_eq!(left, [false, true, false]);
}

#[tokio::test]
async fn nobody_but_an_administrator_and_nobody_at_all_while_it_is_locked() {
    let mut r = rig();
    let (_d, film, path) = plain_film(&r);
    let anna = Actor {
        id: uid(),
        admin: false,
    };
    let no = r
        .svc
        .preview_title(&anna, film, &no_limits())
        .await
        .unwrap_err();
    assert_eq!(no, Refusal::Engine(EngineError::Forbidden));
    let no = r
        .svc
        .delete_title(&anna, film, "x", &[], &[], &no_limits())
        .await
        .unwrap_err();
    assert_eq!(no, Refusal::Engine(EngineError::Forbidden));
    r.svc = r.svc.clone().with_released(SHUT);
    let no = r
        .svc
        .preview_title(&r.admin, film, &no_limits())
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::DeleteLocked);
    let no = r
        .svc
        .delete_title(&r.admin, film, "x", &["y".into()], &[], &no_limits())
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::DeleteLocked);
    assert_eq!(r.world.lock().unwrap().asked, 0);
    assert!(there(&path));
}

#[tokio::test]
async fn files_no_service_knows_stay_and_the_preview_says_so() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    let p = look(&r, film).await;
    let [one] = p.parts.as_slice() else {
        panic!("{p:?}");
    };
    assert_eq!(
        (one.way, one.why.code, one.files),
        (None, Some(DeleteCode::FilesUnknown), 1)
    );
    let no = delete(&r, film, |_| true).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::FilesUnknown);
    assert!(there(&path) && r.changes().is_empty());
}

/// Two libraries with the same show: the whole title through one, a season through the other.
#[tokio::test]
async fn of_two_deletes_of_a_title_at_once_exactly_one_runs() {
    let r = rig();
    let (_d, show, paths) = plain_show(&r);
    let twin = Disk::new(&r).item(
        &r,
        "series",
        "twin",
        None,
        json!({"tmdb": 95_396, "tvdb": 371_980}),
    );
    let p = look(&r, show).await;
    let all: Vec<String> = p.parts.iter().map(|x| x.id.clone()).collect();
    let files = everything(&p, &all);
    r.world.lock().unwrap().late = true;
    let sight = no_limits();
    let (a, b) = tokio::join!(
        r.svc
            .delete_title(&r.admin, show, &p.fingerprint, &all, &files, &sight),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let seen = look(&r, twin).await;
            assert!(
                seen.running && !seen.possible && seen.parts.is_empty(),
                "{seen:?}"
            );
            assert_eq!(seen.why.code, Some(DeleteCode::DeleteRunning));
            r.svc
                .delete_title(
                    &r.admin,
                    twin,
                    &p.fingerprint,
                    &all[..1],
                    &files,
                    &no_limits(),
                )
                .await
        }
    );
    assert!(a.unwrap().done);
    assert_eq!(code(b.unwrap_err()), DeleteCode::DeleteRunning);
    assert!(!paths.iter().any(|p| there(p)));
    assert!(!look(&r, show).await.running);
}

#[tokio::test]
async fn it_goes_on_when_the_caller_hangs_up_and_running_ends_after_an_error_too() {
    for breaks in [false, true] {
        let r = rig();
        let (_d, show, paths) = plain_show(&r);
        {
            let mut w = r.world.lock().unwrap();
            (w.late, w.dies) = (true, breaks);
        }
        let hangs_up = std::time::Duration::from_millis(120);
        // Looked at before the clock runs: on a busy machine the look alone takes that long.
        let p = look(&r, show).await;
        let all: Vec<String> = p.parts.iter().map(|x| x.id.clone()).collect();
        let (files, sight) = (everything(&p, &all), no_limits());
        let going = (r.svc).delete_title(&r.admin, show, &p.fingerprint, &all, &files, &sight);
        let cut = tokio::time::timeout(hangs_up, going).await;
        assert!(cut.is_err(), "it was too fast to be cut off");
        let mut running = true;
        for _ in 0..400 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            r.world.lock().unwrap().down &= !breaks || running;
            running = look(&r, show).await.running;
            if !running {
                break;
            }
        }
        assert!(!running);
        let gone = paths.iter().filter(|p| !Path::new(p).exists()).count();
        assert_eq!(gone, if breaks { 1 } else { 3 });
    }
}

// ---- the engine's own way: neither Radarr nor Sonarr has the title ----

/// A film no service has, and an engine that may delete it itself.
fn own_film(mut r: Rig) -> (Rig, Disk, Id, String) {
    r.svc = r.svc.clone().with_own_way(true);
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film (1999)/Film.mkv", 1920);
    (r, d, film, path)
}

/// Three seasons no service has.
fn own_show(mut r: Rig) -> (Rig, Disk, Id, Vec<String>) {
    r.svc = r.svc.clone().with_own_way(true);
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2, 3]);
    let show = show_id(&r);
    (r, d, show, paths)
}

/// The one reason the preview gives, and that the delete is refused with nothing gone.
async fn stays_because(r: &Rig, item: Id, path: &str, want: DeleteCode) {
    let p = look(r, item).await;
    assert_eq!(
        (p.possible, p.parts[0].why.code),
        (false, Some(want)),
        "{p:?}"
    );
    let no = delete(r, item, |_| true).await.unwrap_err();
    assert_eq!(code(no), want);
    assert!(there(path) && r.changes().is_empty());
}

#[tokio::test]
async fn own_way_takes_the_film_alone_and_names_what_stays() {
    let (r, d, film, path) = own_film(rig());
    let q = r.film(603);
    // It was sent nowhere yet: the request goes with it.
    let beside = |n: &str| d.root.join("Film (1999)").join(n);
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    d.file(&r, other, "Film (1999)/Holiday.mkv", 1280);
    for n in ["Film.de.srt", "poster.jpg"] {
        std::fs::write(beside(n), "x").unwrap();
    }
    let p = look(&r, film).await;
    let files: Vec<_> = p.parts.iter().filter(|x| x.files > 0).collect();
    let [one] = files.as_slice() else {
        panic!("{p:?}");
    };
    assert_eq!(
        (one.way, one.possible, one.files, one.bytes),
        (Some("engine"), true, 1, 1920)
    );
    let stays: Vec<&str> = one.stays.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(stays, ["Holiday.mkv"]);
    let done = delete(&r, film, |_| true).await.unwrap();
    // It lies in the own folder of the film: who knows whether the library read it right.
    assert_eq!(done.code, Some(DeleteCode::VersionLeft));
    assert!(
        !done.done && done.item_gone && done.requests == 1,
        "{done:?}"
    );
    let stays: Vec<_> = (done.stays.iter())
        .map(|s| (s.name.as_str(), s.code()))
        .collect();
    assert_eq!(stays, [("Holiday.mkv", DeleteCode::OtherTitle)]);
    // The engine takes the video alone.
    let left: Vec<_> = done.left.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(left, ["Film.de.srt"]);
    assert!(!there(&path) && !r.store.movie_in_library(603).unwrap());
    for n in ["Holiday.mkv", "Film.de.srt", "poster.jpg"] {
        assert!(beside(n).exists(), "{n}");
    }
    assert!(r.svc.get(&r.admin, q.id).is_err() && r.changes().is_empty());
    let again = r.film(603);
    assert_ne!(again.id, q.id);
    r.round().await;
    assert_eq!(r.state(again.id), RequestState::Processing);
}

#[tokio::test]
async fn own_way_has_a_lock_of_its_own() {
    let (mut r, _d, film, path) = own_film(rig());
    r.svc = use_cases(&r.store, &r.world, &r.now);
    stays_because(&r, film, &path, DeleteCode::FilesUnknown).await;
    // And the other lock counts, too.
    r.svc = r.svc.clone().with_own_way(true).with_released(SHUT);
    let no = r
        .svc
        .preview_title(&r.admin, film, &no_limits())
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::DeleteLocked);
    let anna = Actor {
        id: uid(),
        admin: false,
    };
    let no = r
        .svc
        .delete_title(&anna, film, "x", &["y".into()], &[], &no_limits())
        .await
        .unwrap_err();
    assert_eq!(no, Refusal::Engine(EngineError::Forbidden));
}

#[tokio::test]
async fn own_way_leaves_a_title_a_service_has_to_that_service() {
    let (r, d, film, path) = own_film(rig());
    // Radarr has the film, and another file of it.
    let other = d.file(&r, film, "Film (1999)/Film.better.mkv", 1280);
    film_in(&mut r.world.lock().unwrap(), &other);
    let p = look(&r, film).await;
    let own = p.parts.iter().find(|x| x.service.is_none()).unwrap();
    assert_eq!(
        (own.possible, own.why.code),
        (false, Some(DeleteCode::FilesUnknown))
    );
    let done = delete(&r, film, |x| x.possible).await.unwrap();
    assert!(!there(&other) && there(&path), "{done:?}");
    assert!(!done.item_gone);
}

#[tokio::test]
async fn own_way_stops_at_a_folder_a_service_has_under_another_title() {
    let (r, _d, film, path) = own_film(rig());
    r.world.lock().unwrap().add(
        "movie",
        json!({"tmdbId": 604, "title": "Another", "monitored": true, "path": "/data/movies/film (1999)/"}),
    );
    stays_because(&r, film, &path, DeleteCode::FolderOtherTitle).await;
    r.world.lock().unwrap().movies.clear();
    r.world.lock().unwrap().add(
        "movie",
        json!({"tmdbId": 604, "title": "Another", "path": null}),
    );
    stays_because(&r, film, &path, DeleteCode::ServiceFoldersUnclear).await;
}

#[tokio::test]
async fn own_way_does_nothing_while_a_service_is_silent() {
    let (r, _d, film, path) = own_film(rig());
    let seen = look(&r, film).await;
    let ids = [seen.parts[0].id.clone()];
    r.world.lock().unwrap().down = true;
    let p = look(&r, film).await;
    assert_eq!(
        (p.possible, p.why.code),
        (false, Some(DeleteCode::ServiceSilent))
    );
    let no = r
        .svc
        .delete_title(
            &r.admin,
            film,
            &seen.fingerprint,
            &ids,
            &everything(&seen, &ids),
            &no_limits(),
        )
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::ServiceSilent);
    // Meanwhile Radarr got the film.
    r.world.lock().unwrap().down = false;
    film_in(&mut r.world.lock().unwrap(), &path);
    let no = r
        .svc
        .delete_title(
            &r.admin,
            film,
            &seen.fingerprint,
            &ids,
            &everything(&seen, &ids),
            &no_limits(),
        )
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::DeleteChanged);
    assert!(there(&path));
}

#[tokio::test]
async fn own_way_only_deletes_the_file_the_library_read() {
    let (r, d, film, path) = own_film(rig());
    std::fs::write(&path, "another one").unwrap();
    stays_because(&r, film, &path, DeleteCode::FileChanged).await;
    // A link of the same size: what it points to is not ours.
    let far = d.root.join("far.mkv");
    std::fs::write(&far, "x".repeat(1920)).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&far, &path).unwrap();
    stays_because(&r, film, &path, DeleteCode::FileLink).await;
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, "x".repeat(1920)).unwrap();
    // The same file under another title of the library.
    let other = d.item(&r, "movie", "film-9", None, json!({"tmdb": 9}));
    let copy = d.file(&r, other, "Other/Film.mkv", 1920);
    stays_because(&r, film, &path, DeleteCode::FileTwoTitles).await;
    assert!(there(&copy) && far.exists());
}

#[tokio::test]
async fn own_way_in_a_shared_folder_takes_only_the_film() {
    let (r, d, film, _) = own_film(rig());
    let mine = d.file(&r, film, "All/Film.mkv", 1280);
    let other = d.item(&r, "movie", "film-9", None, json!({"tmdb": 9}));
    let theirs = d.file(&r, other, "All/Other.mkv", 1000);
    let p = look(&r, film).await;
    let stays: Vec<_> = p.parts[0]
        .stays
        .iter()
        .map(|s| (s.name.as_str(), s.code()))
        .collect();
    assert_eq!(stays, [("Other.mkv", DeleteCode::OtherTitle)], "{p:?}");
    let done = delete(&r, film, |_| true).await.unwrap();
    assert_eq!(
        (done.done, done.code),
        (false, Some(DeleteCode::VersionLeft))
    );
    assert!(!there(&mine) && there(&theirs));
}

#[tokio::test]
async fn own_way_takes_only_the_chosen_version() {
    for uhd_goes in [false, true] {
        let (r, d, film, normal) = own_film(rig());
        let uhd = d.file(&r, film, "Film (1999)/Film.2160p.mkv", 3840);
        let done = delete(&r, film, |x| (x.quality == "4k") == uhd_goes)
            .await
            .unwrap();
        assert!(done.done && !done.item_gone, "{done:?}");
        assert_eq!((there(&normal), there(&uhd)), (uhd_goes, !uhd_goes));
        assert!(r.store.movie_in_library(603).unwrap());
    }
}

#[tokio::test]
async fn own_way_takes_one_season_and_a_file_over_two_only_with_both() {
    let (r, d, show, paths) = own_show(rig());
    let e: Id = r
        .store
        .db()
        .read_blocking(|c| {
            let q = "SELECT id FROM item WHERE logical_key = 'show-1-1'";
            let raw: Vec<u8> = c.query_row(q, [], |x| x.get(0)).unwrap();
            Ok(Id::from_bytes(raw.try_into().unwrap()))
        })
        .unwrap();
    let both = d.file(&r, e, "Show/Season 1/Show - S01E06-S02E01.mkv", 1280);
    let p = look(&r, show).await;
    let tied: Vec<bool> = (p.parts.iter())
        .map(|x| x.stays.iter().any(|s| s.code() == DeleteCode::OtherSeason))
        .collect();
    assert_eq!(tied, [true, true, false], "{p:?}");
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(done.done, "{done:?}");
    assert_eq!(done.stays[0].code(), DeleteCode::OtherSeason);
    let left: Vec<bool> = paths.iter().map(|p| there(p)).collect();
    assert_eq!((left, there(&both)), (vec![false, true, true], true));
    // Season 1 is only that file now: not without season 2.
    let no = delete(&r, show, |x| x.season == Some(1)).await.unwrap_err();
    assert_eq!(code(no), DeleteCode::TiedAlone);
    assert!(there(&both));
    let done = delete(&r, show, |x| x.season < Some(3)).await.unwrap();
    assert!(
        done.done && done.stays.is_empty() && !done.item_gone,
        "{done:?}"
    );
    assert!(!there(&both) && !there(&paths[1]) && there(&paths[2]));
}

#[tokio::test]
async fn own_way_where_the_engine_may_only_read_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let set = |dir: &Path, mode| {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let (r, _d, film, path) = own_film(rig());
    let dir = Path::new(&path).parent().unwrap().to_owned();
    set(&dir, 0o555);
    if std::fs::write(dir.join("root"), "x").is_ok() {
        panic!("run this test as an ordinary user");
    }
    stays_because(&r, film, &path, DeleteCode::FolderReadOnly).await;
    set(&dir, 0o755);

    // One of three seasons is shut only after the preview's last look: what went is told, a second try does the rest.
    let (r, _d, show, paths) = own_show(rig());
    let shut = Path::new(&paths[1]).parent().unwrap().to_owned();
    let watch = {
        let (first, shut) = (paths[0].clone(), shut.clone());
        std::thread::spawn(move || {
            while Path::new(&first).exists() {
                std::thread::yield_now();
            }
            set(&shut, 0o555);
        })
    };
    let done = delete(&r, show, |_| true).await.unwrap();
    watch.join().unwrap();
    set(&shut, 0o755);
    if !done.done {
        assert_eq!(done.code, Some(DeleteCode::DeleteUnfinished));
        assert_eq!(
            done.parts[1].why.code,
            Some(DeleteCode::EngineRefused),
            "{done:?}"
        );
        assert!(!there(&paths[0]) && there(&paths[1]) && there(&paths[2]));
        assert!(delete(&r, show, |_| true).await.unwrap().done);
    }
    assert!(!paths.iter().any(|p| there(p)));
}

#[tokio::test]
async fn own_way_proves_nothing_on_a_disk_that_is_away() {
    let (r, d, film, path) = own_film(rig());
    let seen = look(&r, film).await;
    let away = d.root.with_extension("away");
    std::fs::rename(&d.root, &away).unwrap();
    std::fs::create_dir(&d.root).unwrap();
    let p = look(&r, film).await;
    assert_eq!(
        (p.possible, p.why.code),
        (false, Some(DeleteCode::FileNotSeen))
    );
    let ids = [seen.parts[0].id.clone()];
    let no = r
        .svc
        .delete_title(
            &r.admin,
            film,
            &seen.fingerprint,
            &ids,
            &everything(&seen, &ids),
            &no_limits(),
        )
        .await
        .unwrap_err();
    assert_eq!(code(no), DeleteCode::DeleteChanged);
    assert!(r.store.movie_in_library(603).unwrap());
    std::fs::remove_dir(&d.root).unwrap();
    std::fs::rename(&away, &d.root).unwrap();
    assert!(there(&path));
}
