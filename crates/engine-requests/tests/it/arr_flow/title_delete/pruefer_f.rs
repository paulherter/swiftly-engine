//! Probes of an independent check against the source of Radarr 7.1.2 and Sonarr 4.0.20. `f1` to `f7`: something is lost, lost without
//! being named, or called deleted while it is there. `f8`: a folder that stops the delete without need. `f9`: controls. Since the
//! preview lists every file, a strange one does not lock any more: it is named, and nothing goes without its tick.

use super::*;

fn film_with(r: &Rig, path: &str, beside: &[&str]) -> (Disk, Id, String) {
    let d = Disk::new(r);
    let film = d.film(r);
    let full = d.file(r, film, path, 1920);
    let folder = d.root.join(path.split('/').next().unwrap());
    {
        let mut w = r.world.lock().unwrap();
        film_in(&mut w, &full);
        w.movies.get_mut(&1).unwrap()["path"] = json!(folder);
        let row = |n: &&str| json!({"movieId": 1, "movieFileId": 11, "relativePath": n});
        w.extras = Some(beside.iter().map(row).collect());
    }
    for n in beside {
        put(&folder.join(n));
    }
    (d, film, full)
}

fn put(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

/// The service takes these along with the video, as the real one does.
fn takes_along(r: &Rig, files: Vec<std::path::PathBuf>) {
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        for f in &files {
            let _ = std::fs::remove_file(f);
        }
    }));
}

/// `strange` is of something else: it may not go with the film.
async fn film_stays_for(path: &str, strange: &str) {
    let r = rig();
    let (d, film, full) = film_with(&r, path, &[strange]);
    let file = d.root.join(path.split('/').next().unwrap()).join(strange);
    takes_along(&r, vec![file.clone()]);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await;
    assert!(
        file.exists(),
        "{strange} is lost; preview: {p:?}; answer: {done:?}"
    );
    assert!(there(&full));
    goes_only_with_its_tick(&r, film, |_| true, strange).await;
}

/// A show in the library with one file for each of these: season, episode, path, width. Sonarr has those of `known`.
fn show_of(r: &Rig, files: &[(u32, u32, &str, i64)], known: &[usize]) -> (Disk, Id, Vec<String>) {
    let d = Disk::new(r);
    drop(d.show(r, &[]));
    let show = show_id(r);
    let (mut seasons, mut episodes) = (BTreeMap::new(), BTreeMap::new());
    let mut paths = Vec::new();
    for &(n, m, path, width) in files {
        let s = *seasons.entry(n).or_insert_with(|| {
            let s = d.item(r, "season", &format!("show-{n}"), Some(show), json!({}));
            sql(r, move |c| {
                let q = "INSERT INTO season(item_id,number) VALUES (?1,?2)";
                c.execute(q, rusqlite::params![raw(s), n]).unwrap();
            });
            s
        });
        let e = *episodes.entry((n, m)).or_insert_with(|| {
            let e = d.item(r, "episode", &format!("show-{n}-{m}"), Some(s), json!({}));
            sql(r, move |c| {
                let q = "INSERT INTO episode(item_id,number,season_number) VALUES (?1,?3,?2)";
                c.execute(q, rusqlite::params![raw(e), n, m]).unwrap();
            });
            e
        });
        paths.push(d.file(r, e, path, width));
    }
    let l: Vec<(u32, &str)> = known
        .iter()
        .map(|i| (files[*i].0, paths[*i].as_str()))
        .collect();
    let mut w = r.world.lock().unwrap();
    show_in(&mut w, &l);
    for s in w.series.values_mut() {
        s["path"] = json!(d.root.join("Show"));
    }
    drop(w);
    (d, show, paths)
}

// ---- f1: a word behind the name that is a language and the name of another film ----

/// Saw VI (2009) beside Saw (2004): `vi` is Vietnamese.
#[tokio::test]
async fn f1a_the_subtitle_of_saw_vi_goes_with_saw() {
    film_stays_for("Saw (2004)/Saw.mkv", "Saw VI.srt").await;
}

/// Thin Ice (2011) beside Thin (2006): `ice` is Icelandic.
#[tokio::test]
async fn f1b_the_subtitle_of_thin_ice_goes_with_thin() {
    film_stays_for("Thin (2006)/Thin.mkv", "Thin Ice.srt").await;
}

/// Broken English (2007) beside Broken (2012), with blanks, as people write a title and no program a language.
#[tokio::test]
async fn f1c_the_subtitle_of_broken_english_goes_with_broken() {
    film_stays_for("Broken (2012)/Broken.mkv", "Broken English.srt").await;
}

/// Epic Movie (2007) beside Epic (2013): `movie` is a kind of picture.
#[tokio::test]
async fn f1d_the_picture_of_epic_movie_goes_with_epic() {
    film_stays_for("Epic (2013)/Epic.mkv", "Epic Movie.jpg").await;
}

// ---- f2: in `Subs` every subtitle counts as the film's, whatever it is called ----

#[tokio::test]
async fn f2a_a_subtitle_of_another_film_in_the_folder_for_subtitles() {
    film_stays_for("Film (1999)/Film.mkv", "Subs/Matrix Reloaded (2003).de.srt").await;
}

#[tokio::test]
async fn f2b_an_own_subtitle_in_the_folder_for_subtitles() {
    film_stays_for("Film (1999)/Film.mkv", "Subs/Urlaub.srt").await;
}

// ---- f3: the other version of an episode ----

/// Sonarr has the episode in HD; the library has a 4K version beside it that Sonarr does not know. Sonarr reads S01E01 in the name of
/// the subtitle of that one and keeps it with its own file. Only HD is ticked.
#[tokio::test]
async fn f3_the_subtitle_of_the_4k_version_of_an_episode_goes_with_the_hd_one() {
    let r = rig();
    let files = [
        (1, 1, "Show/Season 1/Show - S01E01 - 1080p.mkv", 1920),
        (1, 1, "Show/Season 1/Show - S01E01 - 2160p.mkv", 3840),
    ];
    let (d, show, paths) = show_of(&r, &files, &[0]);
    let more = d.root.join("Show/Season 1/Show - S01E01 - 2160p.de.srt");
    put(&more);
    takes_along(&r, vec![more.clone()]);
    let p = look(&r, show).await;
    let done = delete(&r, show, |x| x.quality == "hd").await;
    assert!(there(&paths[1]), "the 4K version itself stays");
    assert!(more.exists(), "lost; preview: {p:?}; answer: {done:?}");
}

// ---- f4: Sonarr reads the day from the name of the folder ----

/// `Parser.ParsePath` reads `2019-03-05 Notizen.txt`; `has_digit` looks at `Notizen` alone.
#[tokio::test]
async fn f4_own_notes_in_a_folder_called_like_the_day_of_an_episode() {
    let r = rig();
    let files = [(1, 1, "Show/Season 1/Show - 2019-03-05.mkv", 1920)];
    let (d, show, paths) = show_of(&r, &files, &[0]);
    let more = d.root.join("Show/2019-03-05/Notizen.txt");
    put(&more);
    takes_along(&r, vec![more.clone()]);
    let p = look(&r, show).await;
    let done = delete(&r, show, |_| true).await;
    assert!(more.exists(), "lost; preview: {p:?}; answer: {done:?}");
    assert!(there(&paths[0]));
}

// ---- f5: called deleted while a version is there ----

async fn film_not_done(path: &str, more: &str) {
    let r = rig();
    let (d, film, full) = film_with(&r, path, &[]);
    let more = d.root.join(more);
    put(&more);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await.unwrap();
    assert!(!there(&full) && more.exists());
    assert!(!done.done, "called done; preview: {p:?}; answer: {done:?}");
}

/// The file of Radarr lies one folder deeper than the version nobody has read yet: only its own folder is looked at.
#[tokio::test]
async fn f5a_a_version_one_folder_above_the_file_of_radarr() {
    film_not_done("Film (1999)/HD/Film.mkv", "Film (1999)/Film - 2160p.mkv").await;
}

/// The same for an episode in a folder of its own, not read yet, below the one of the season.
#[tokio::test]
async fn f5b_an_episode_of_the_season_in_a_folder_of_its_own() {
    let r = rig();
    let files = [(1, 1, "Show/Season 1/Show - S01E01.mkv", 1920)];
    let (d, show, _) = show_of(&r, &files, &[0]);
    let more = d
        .root
        .join("Show/Season 1/Show.S01E01.2160p-GRP/Show.S01E01.2160p-GRP.mkv");
    put(&more);
    let p = look(&r, show).await;
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(more.exists());
    assert!(!done.done, "called done; preview: {p:?}; answer: {done:?}");
}

/// And one right in the folder of the show.
#[tokio::test]
async fn f5c_an_episode_of_the_season_right_in_the_folder_of_the_show() {
    let r = rig();
    let files = [(1, 1, "Show/Season 1/Show - S01E01.mkv", 1920)];
    let (d, show, _) = show_of(&r, &files, &[0]);
    let more = d.root.join("Show/Show - S01E01 - 2160p.mkv");
    put(&more);
    let p = look(&r, show).await;
    let done = delete(&r, show, |x| x.season == Some(1)).await.unwrap();
    assert!(more.exists());
    assert!(!done.done, "called done; preview: {p:?}; answer: {done:?}");
}

/// The film under its German name in its own folder.
#[tokio::test]
async fn f5d_a_version_with_the_title_in_another_language() {
    let path = "The Godfather (1972)/The Godfather (1972).mkv";
    film_not_done(path, "The Godfather (1972)/Der Pate.mkv").await;
}

/// The film as a copied Blu-ray in the same folder.
#[tokio::test]
async fn f5e_a_version_as_a_disc_folder() {
    film_not_done("Film (1999)/Film.mkv", "Film (1999)/BDMV/STREAM/00800.m2ts").await;
}

// ---- f6: what the answer names ----

fn two_versions(r: &Rig, pictures: &[String]) -> (Disk, Id, Vec<std::path::PathBuf>) {
    let l: Vec<&str> = pictures.iter().map(String::as_str).collect();
    let (d, film, _) = film_with(r, "Film (1999)/Film.mkv", &l);
    d.file(r, film, "Film (1999)/Film - 2160p.mkv", 3840);
    let dir = d.root.join("Film (1999)");
    let l = pictures.iter().map(|n| dir.join(n)).collect();
    (d, film, l)
}

/// Radarr deletes what it keeps in `HandleAsync(MovieFileDeletedEvent)`, after its answer.
#[tokio::test]
async fn f6a_a_picture_that_goes_a_moment_after_the_answer_is_not_named() {
    let r = rig();
    let (_d, film, l) = two_versions(&r, &["poster.jpg".into()]);
    let file = l[0].clone();
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        let file = file.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = std::fs::remove_file(file);
        });
    }));
    let hd = |x: &PartView| x.quality == "hd";
    assert!(delete(&r, film, hd).await.is_err() && l[0].exists());
    let done = delete_ticked(&r, film, hd).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert!(!l[0].exists());
    let gone: Vec<_> = done
        .gone
        .iter()
        .map(|x| (x.path.as_str(), x.listed))
        .collect();
    assert_eq!(gone, [("Film.mkv", true), ("poster.jpg", true)], "{done:?}");
}

/// Twenty are named, and nobody says that there were more.
#[tokio::test]
async fn f6b_more_than_twenty_pictures_that_went_are_not_all_told() {
    let r = rig();
    let names: Vec<String> = (1..=25).map(|n| format!("fanart{n}.jpg")).collect();
    let (_d, film, l) = two_versions(&r, &names);
    takes_along(&r, l.clone());
    let hd = |x: &PartView| x.quality == "hd";
    assert!(delete(&r, film, hd).await.is_err() && l.iter().all(|p| p.exists()));
    let done = delete_ticked(&r, film, hd).await.unwrap();
    assert!(!l.iter().any(|p| p.exists()));
    let told = |n: &String| done.gone.iter().any(|x| x.path == *n && x.listed);
    assert!(names.iter().all(told), "{:?}", done.gone);
}

// ---- f7: between the last look and the order ----

/// The last look is before the first file; while that one goes, something is put beside the second, and Sonarr reads the folder.
#[tokio::test]
async fn f7_a_file_that_appears_while_the_first_season_goes_is_lost_with_the_second() {
    let r = rig();
    let (d, show, paths) = plain_show(&r);
    let more = d.root.join("Show/Season 2/Urlaub.srt");
    let (file, first) = (more.clone(), paths[0].clone());
    let lost = Arc::new(std::sync::Mutex::new(false));
    let seen = Arc::clone(&lost);
    r.world.lock().unwrap().on_delete = Some(Box::new(move |p| {
        std::fs::remove_file(p).unwrap();
        if p == first {
            std::fs::write(&file, "x").unwrap();
        } else if p.contains("Season 2") && file.exists() {
            std::fs::remove_file(&file).unwrap();
            *seen.lock().unwrap() = true;
        }
    }));
    let done = delete(&r, show, |x| x.season != Some(3)).await;
    assert!(!*lost.lock().unwrap(), "lost; answer: {done:?}");
}

// ---- f8: stops without need ----

async fn show_goes_with(beside: &str, season: u32) {
    let r = rig();
    let files = [
        (1, 1, "Show/Season 1/Show - S01E01 - Pilot.mkv", 1920),
        (2, 1, "Show/Season 2/Show - S02E01 - Again.mkv", 1920),
    ];
    let (d, show, _) = show_of(&r, &files, &[0, 1]);
    put(&d.root.join(beside));
    let p = look(&r, show).await;
    let part = p.parts.iter().find(|x| x.season == Some(season)).unwrap();
    assert!(part.possible, "{beside}: {:?}", part.why);
}

/// Sonarr writes it itself (metadata "Plex", off by default): every season of every show is locked. It never belongs to an episode.
#[tokio::test]
async fn f8a_the_plexmatch_file_sonarr_writes_locks_the_show() {
    show_goes_with("Show/.plexmatch", 1).await;
}

/// Metadata "Kometa" of Sonarr, off by default.
#[tokio::test]
async fn f8b_the_episode_picture_sonarr_writes_for_kometa_locks_the_season() {
    show_goes_with("Show/Season 1/S01E01.jpg", 1).await;
}

/// It says itself that it is of season 2; nothing of season 1 can have it.
#[tokio::test]
async fn f8c_a_subtitle_of_season_two_with_another_name_locks_season_one() {
    show_goes_with("Show/Season 2/Show.S02E01.German.srt", 1).await;
}

async fn film_goes_with(beside: &str) {
    let r = rig();
    let (_d, film, _) = film_with(&r, "Film (1999)/Film.mkv", &[beside]);
    let p = look(&r, film).await;
    assert!(p.possible, "{beside}: {:?}", p.why);
}

/// `und`: the language is not known, ISO 639-2.
#[tokio::test]
async fn f8d_a_subtitle_without_a_known_language_locks_the_film() {
    film_goes_with("Film.und.srt").await;
}

/// `en-IN`: a country that is not in the list.
#[tokio::test]
async fn f8e_a_subtitle_with_a_country_that_is_not_in_the_list_locks_the_film() {
    film_goes_with("Film.en-IN.srt").await;
}

/// The folder Jellyfin reads theme songs from.
#[tokio::test]
async fn f8f_the_folder_for_theme_music_locks_the_film() {
    film_goes_with("theme-music/theme.mp3").await;
}

// ---- f9: controls, these hold ----

#[tokio::test]
async fn f9a_names_that_go_on_need_a_tick() {
    for (path, strange) in [
        ("Saw (2004)/Saw.mkv", "Saw II.srt"),
        ("Film (1999)/Film.mkv", "Film.Extended.srt"),
        ("Film (1999)/Film.mkv", "Film.2003.it.srt"),
        ("It (2017)/It.mkv", "It.Follows.srt"),
        ("Film (1999)/Film.mkv", "Subs/Film 2.de.srt"),
        ("Film (1999)/Film.mkv", "Soundtrack/folder.jpg"),
        ("Film (1999)/Film.mkv", "Film/Up.srt"),
    ] {
        film_stays_for(path, strange).await;
    }
}

/// The subtitle of the other version of a film, scanned and known.
#[tokio::test]
async fn f9b_the_subtitle_of_the_4k_version_of_a_film_needs_a_tick() {
    let r = rig();
    let (d, film, l) = two_versions(&r, &["Film - 2160p.de.srt".into()]);
    takes_along(&r, l.clone());
    let p = look(&r, film).await;
    assert!(
        delete(&r, film, |x| x.quality == "hd").await.is_err(),
        "{p:?}"
    );
    assert!(l[0].exists() && d.root.join("Film (1999)/Film.mkv").exists());
}

/// A folder behind a link: Radarr follows it.
#[tokio::test]
async fn f9c_a_linked_folder_locks() {
    let r = rig();
    let (d, film, full) = film_with(&r, "Film (1999)/Film.mkv", &[]);
    let other = d.root.join("Elsewhere");
    put(&other.join("notes.txt"));
    std::os::unix::fs::symlink(&other, d.root.join("Film (1999)/More")).unwrap();
    assert!(!look(&r, film).await.possible);
    assert!(delete(&r, film, |_| true).await.is_err() && there(&full));
}
