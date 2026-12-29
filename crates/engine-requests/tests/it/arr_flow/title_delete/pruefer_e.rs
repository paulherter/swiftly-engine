//! Probes of an independent check: which file does the engine take for what, and what do Radarr (7.1.2) and Sonarr (4.0.20) do with
//! the same file. The made service here deletes what the real one keeps with the file (`ExtraFileService`, `MovieFileDeletedEvent`
//! and `EpisodeFileDeletedEvent`): in every probe that file has to be there afterwards, or its delete has to be refused. Since the
//! preview lists every file, "refused" means: the file is named, and nothing goes without its tick.

use super::*;

/// A film with a file of this path in the library and in Radarr, and more files beside it that Radarr keeps with it.
fn film_with(r: &Rig, path: &str, beside: &[&str]) -> (Disk, Id, String) {
    let d = Disk::new(r);
    let film = d.film(r);
    let full = d.file(r, film, path, 1920);
    film_in(&mut r.world.lock().unwrap(), &full);
    let folder = Path::new(&full).parent().unwrap().to_owned();
    let mut rows = Vec::new();
    for n in beside {
        let file = folder.join(n);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "x").unwrap();
        rows.push(json!({"movieId": 1, "movieFileId": 11, "relativePath": n}));
    }
    r.world.lock().unwrap().extras = Some(rows);
    (d, film, full)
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

/// Nothing of `strange` may go with the film, and the reason names it.
async fn film_stays_for(path: &str, beside: &[&str], strange: &str) {
    let r = rig();
    let (_d, film, full) = film_with(&r, path, beside);
    let folder = Path::new(&full).parent().unwrap();
    takes_along(&r, beside.iter().map(|n| folder.join(n)).collect());
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await;
    assert!(
        folder.join(strange).exists(),
        "{strange} is lost; preview: {p:?}; answer: {done:?}"
    );
    assert!(there(&full));
    goes_only_with_its_tick(&r, film, |_| true, strange).await;
}

// ---- the folder is called like the file, as Jellyfin, Kodi and tinyMediaManager want it ----

/// `fit` takes everything in a folder with the name of the video for its companion. Meant for `Subs/<name>/2_English.srt`, it is
/// true for the folder of the film itself as well.
#[tokio::test]
async fn e1_a_strange_subtitle_in_a_folder_called_like_the_film() {
    let film = "Film (1999)/Film (1999).mkv";
    film_stays_for(film, &["Urlaub.srt"], "Urlaub.srt").await;
}

#[tokio::test]
async fn e1b_own_notes_in_a_folder_called_like_the_film() {
    let film = "Film (1999)/Film (1999).mkv";
    film_stays_for(film, &["Notizen.txt"], "Notizen.txt").await;
}

/// The other video is there and fits its subtitle exactly, but its name is shorter than the one of the folder.
#[tokio::test]
async fn e1c_the_subtitle_of_another_film_in_a_folder_called_like_the_film() {
    let r = rig();
    let (d, film, path) = film_with(&r, "Film (1999)/Film (1999).mkv", &["Up.de.srt"]);
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    let theirs = d.file(&r, other, "Film (1999)/Up.mkv", 1280);
    let subtitle = d.root.join("Film (1999)/Up.de.srt");
    takes_along(&r, vec![subtitle.clone()]);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await;
    assert!(there(&theirs));
    assert!(subtitle.exists(), "lost; preview: {p:?}; answer: {done:?}");
    assert!(there(&path));
    goes_only_with_its_tick(&r, film, |_| true, "Up.de.srt").await;
}

/// The same with a folder per episode; Sonarr reads the episode from the folder when the name of the file says none.
#[tokio::test]
async fn e1d_a_strange_file_in_a_folder_called_like_the_episode() {
    episode_stays_for("Show S01E01", "Show S01E01.mkv", "Urlaub.srt").await;
}

/// The control: what surely is the film's still goes with it in such a folder.
#[tokio::test]
async fn e1e_control_a_normal_folder_called_like_the_film_goes() {
    let r = rig();
    let beside = ["Film (1999).de.srt", "Film (1999).nfo", "poster.jpg"];
    let (_d, film, path) = film_with(&r, "Film (1999)/Film (1999).mkv", &beside);
    assert!(delete(&r, film, |_| true).await.unwrap().done);
    assert!(!there(&path));
}

// ---- names that begin alike ----

/// Written with dots the name of another film goes on just like a language does. (Radarr keeps only what has a year in its own name
/// or in the one of its folder.)
#[tokio::test]
async fn e2_the_subtitle_of_a_sequel_whose_name_goes_on_with_a_dot() {
    let other = "Matrix.Reloaded.2003.srt";
    film_stays_for("Matrix (1999)/Matrix.mkv", &[other], other).await;
}

#[tokio::test]
async fn e2b_the_subtitle_of_the_second_film_with_a_dot_before_the_number() {
    film_stays_for("Film (1999)/Film.mkv", &["Film.2.srt"], "Film.2.srt").await;
}

/// The other video is there, but its name is spelled in the other Unicode form than the one of its subtitle.
#[tokio::test]
async fn e2c_the_subtitle_of_another_film_in_the_other_unicode_form() {
    let r = rig();
    let subtitle = "Film.U\u{308}bung.srt";
    let (d, film, path) = film_with(&r, "Film (1999)/Film.mkv", &[subtitle]);
    let other = d.item(&r, "movie", "film-604", None, json!({"tmdb": 604}));
    d.file(&r, other, "Film (1999)/Film.\u{dc}bung.mkv", 1280);
    let subtitle = d.root.join("Film (1999)").join(subtitle);
    takes_along(&r, vec![subtitle.clone()]);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await;
    assert!(subtitle.exists(), "lost; preview: {p:?}; answer: {done:?}");
    assert!(there(&path));
    goes_only_with_its_tick(&r, film, |_| true, "Film.U\u{308}bung.srt").await;
}

// ---- general names ----

/// `disc`, `movie`, `cover` with any ending of a companion count as made by a media program: music and own notes too.
#[tokio::test]
async fn e3_the_music_of_the_film_called_disc() {
    film_stays_for("Film (1999)/Film.mkv", &["disc1.flac"], "disc1.flac").await;
}

#[tokio::test]
async fn e3b_own_notes_called_movie() {
    film_stays_for("Film (1999)/Film.mkv", &["movie.txt"], "movie.txt").await;
}

// ---- what Sonarr finds without a number in the name of the file ----

/// An episode in a folder of its own; `strange` lies beside it.
async fn episode_stays_for(folder: &str, video: &str, strange: &str) {
    let r = rig();
    let d = Disk::new(&r);
    drop(d.show(&r, &[]));
    let show = show_id(&r);
    let s = d.item(&r, "season", "show-1", Some(show), json!({}));
    let e = d.item(&r, "episode", "show-1-1", Some(s), json!({}));
    sql(&r, move |c| {
        let q = "INSERT INTO season(item_id,number) VALUES (?1,1)";
        c.execute(q, rusqlite::params![raw(s)]).unwrap();
        let q = "INSERT INTO episode(item_id,number,season_number) VALUES (?1,1,1)";
        c.execute(q, rusqlite::params![raw(e)]).unwrap();
    });
    let path = d.file(&r, e, &format!("Show/{folder}/{video}"), 1920);
    show_in(&mut r.world.lock().unwrap(), &[(1, &path)]);
    let more = d.root.join("Show").join(folder).join(strange);
    std::fs::write(&more, "x").unwrap();
    takes_along(&r, vec![more.clone()]);
    let p = look(&r, show).await;
    let done = delete(&r, show, |x| x.season == Some(1)).await;
    assert!(more.exists(), "lost; preview: {p:?}; answer: {done:?}");
    assert!(there(&path));
    let first = |x: &PartView| x.season == Some(1);
    goes_only_with_its_tick(&r, show, first, &format!("{folder}/{strange}")).await;
}

/// `Parser.ParsePath` reads `<folder> <file>` when the file alone says nothing: `Show.S01E01.1080p-GRP Urlaub.srt` is S01E01.
/// `disk::has_digit` looks at the name of the file only.
#[tokio::test]
async fn e4_a_strange_subtitle_without_a_number_in_the_folder_of_an_episode() {
    let folder = "Show.S01E01.1080p-GRP";
    episode_stays_for(folder, "grp-show.s01e01.mkv", "Urlaub.srt").await;
}

/// `ParseSpecialEpisodeTitle`: a name with the title of a special in it goes to that special, without any number.
#[tokio::test]
async fn e5_own_notes_with_the_title_of_a_special() {
    let r = rig();
    let d = Disk::new(&r);
    let paths = d.show(&r, &[0, 1]);
    {
        let mut w = r.world.lock().unwrap();
        show_in(&mut w, &[(0, &paths[0]), (1, &paths[1])]);
        let special = w.episodes.values_mut().find(|e| e["seasonNumber"] == 0);
        special.unwrap()["title"] = json!("Making Of");
    }
    let more = d.root.join("Show/Making Of.txt");
    std::fs::write(&more, "x").unwrap();
    takes_along(&r, vec![more.clone()]);
    let show = show_id(&r);
    let p = look(&r, show).await;
    let done = delete(&r, show, |x| x.season == Some(0)).await;
    assert!(more.exists(), "lost; preview: {p:?}; answer: {done:?}");
}

// ---- the same name, spelled in another way ----

/// Radarr names the file in one Unicode form, the disk shows it here in the other (a share seen from a Mac): it is the same file.
#[tokio::test]
async fn e6_a_kept_file_the_service_spells_in_the_other_unicode_form() {
    let r = rig();
    let (_d, film, path) = film_with(&r, "Film (1999)/Film.mkv", &["Gru\u{308}sse.srt"]);
    r.world.lock().unwrap().extras = Some(vec![
        json!({"movieId": 1, "movieFileId": 11, "relativePath": "Gr\u{fc}sse.srt"}),
    ]);
    let file = Path::new(&path).with_file_name("Gru\u{308}sse.srt");
    takes_along(&r, vec![file.clone()]);
    let p = look(&r, film).await;
    let done = delete(&r, film, |_| true).await;
    assert!(file.exists(), "lost; preview: {p:?}; answer: {done:?}");
}
