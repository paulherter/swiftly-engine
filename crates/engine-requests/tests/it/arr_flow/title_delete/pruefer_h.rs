//! Probes of an independent check against the source of Radarr 7.1.2.11103 and Sonarr 4.0.20.3014. A red test is a break, but for `h9`.
//! `h1`: the shape of a picture or `24x7` in a name is taken for a season (`disk::seasons_in`), so the file is in no list and Sonarr is
//! not asked. `h2`: two ways to count in one name. `h3`: called deleted while a version lies there. `h4`: ticks and ties nobody needs.
//! `h9`: controls, they have to be green.
//!
//! What Sonarr reads was taken from its own patterns (`Parser.cs`, `Parser.ParsePath`), one by one, and stands at each test.

use super::*;

const ONE: (u32, &str) = (1, "Show/Season 01/Show - S01E01.mkv");
const TWO: (u32, &str) = (2, "Show/Season 02/Show - S02E01.mkv");

fn put(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

/// A show in the library and in Sonarr with one episode file for each season; as in `pruefer_g`, with any folder.
fn show_at(r: &Rig, folder: &str, files: &[(u32, &str)]) -> (Disk, Id, Vec<String>) {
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
        s["path"] = json!(d.root.join(folder));
    }
    drop(w);
    (d, show, paths)
}

/// What the list of a season says of the files whose path ends so: whether each needs a tick.
fn ticks(p: &TitlePreview, season: u32, file: &str) -> Vec<bool> {
    let of = p.parts.iter().filter(|x| x.season == Some(season));
    let l = of.flat_map(|x| &x.list).filter(|x| x.path.ends_with(file));
    l.map(|x| x.needs_tick).collect()
}

/// Season 1 goes with every tick there is. Sonarr keeps `more` with a file of season 1 and takes it along. Named, or still there?
async fn season_1_goes_with(more: &str) {
    let r = rig();
    let (d, show, paths) = show_at(&r, "Show", &[ONE, TWO]);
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
    let name = more.file_name().unwrap().to_str().unwrap();
    let named = !ticks(&p, 1, name).is_empty();
    let done = delete_ticked(&r, show, |x| x.season == Some(1)).await;
    assert!(there(&paths[1]), "the video of the other season stays");
    // Refused before anything went is fine too.
    let gone = done.map(|x| x.gone);
    assert!(more.exists() || named, "lost and never named: {gone:?}");
}

/// Sonarr: number 1 counted through (`Season 01 cover [16x9]`), which is S01E01.
#[tokio::test]
async fn h1a_a_picture_of_season_1_with_its_shape_in_the_name() {
    season_1_goes_with("Show/Season 01/cover [16x9].jpg").await;
}

/// Sonarr: number 2 counted through (`Season 02 Hintergrund (16x9)`), which is S01E02. It is a file of season 2 and goes with season 1.
#[tokio::test]
async fn h1b_a_picture_of_season_2_with_its_shape_goes_with_season_1() {
    season_1_goes_with("Show/Season 02/Hintergrund (16x9).jpg").await;
}

/// Sonarr: number 3 counted through, S01E03.
#[tokio::test]
async fn h1c_a_subtitle_of_season_1_with_the_shape_of_the_picture() {
    season_1_goes_with("Show/Season 01/Show - 03 [16x9].de.srt").await;
}

/// `24x7` in the title of an episode; `least` in `seasons_marked` sees to it only when `1x06` stands in front of it.
#[tokio::test]
async fn h1d_a_note_with_24x7_in_its_name() {
    season_1_goes_with("Show/Season 01/Show - 03 (24x7).srt").await;
}

/// Sonarr: number 5 counted through. The season in brackets is not what it goes by.
#[tokio::test]
async fn h2_a_number_counted_through_beside_a_season() {
    season_1_goes_with("Show/Season 02/[Grp] Show - 05 (S02E01).srt").await;
}

/// The folder has the name of the film in another language and no year, and the library took the second version for another title.
/// `is_shared` lets it lie there and says `done`.
#[tokio::test]
async fn h3_a_version_in_a_folder_with_a_translated_name() {
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Der Pate/Film.1972.1080p.mkv", 1920);
    let other = d.item(&r, "movie", "film-9", None, json!({"tmdb": 9}));
    let uhd = d.file(&r, other, "Der Pate/Der Pate 2160p.mkv", 3840);
    film_in(&mut r.world.lock().unwrap(), &path);
    let done = delete_ticked(&r, film, |_| true).await.unwrap();
    assert!(!there(&path) && there(&uhd), "{done:?}");
    assert!(!done.done, "called deleted, a version is there: {done:?}");
}

/// The folder has its number as Sonarr (`{TvdbId}`) and Jellyfin write it. Sonarr reads nothing in `<folder> clearlogo`.
#[tokio::test]
async fn h4a_the_number_of_the_show_in_its_folder_makes_no_episode() {
    for folder in [
        "Show (2019) {tvdb-371980}",
        "Show (2019) [tvdbid-371980]",
        "Show (2019) {imdb-tt12345678}",
    ] {
        let r = rig();
        let one = format!("{folder}/Season 01/Show - S01E01.mkv");
        let two = format!("{folder}/Season 02/Show - S02E01.mkv");
        let (d, show, _) = show_at(&r, folder, &[(1, one.as_str()), (2, two.as_str())]);
        for name in ["clearlogo.png", "landscape.jpg", "theme.mp3"] {
            put(&d.root.join(folder).join(name));
        }
        // What the real one answers here.
        r.world.lock().unwrap().parses = Some(|_| Value::Null);
        let p = look(&r, show).await;
        for name in ["clearlogo.png", "landscape.jpg", "theme.mp3"] {
            assert_eq!(ticks(&p, 1, name), [false; 0], "{folder}/{name}");
        }
    }
}

/// Sonarr writes it itself (`PlexMetadata`) and keeps it for the show.
#[tokio::test]
async fn h4b_the_plexmatch_of_sonarr_itself_needs_no_tick() {
    let r = rig();
    let (d, show, _) = show_at(&r, "Show", &[ONE, TWO]);
    put(&d.root.join("Show/.plexmatch"));
    let p = look(&r, show).await;
    assert!(!ticks(&p, 1, ".plexmatch").contains(&true), "{p:?}");
}

/// The shape of the picture is no second season: season 1 can go with all of its files.
#[tokio::test]
async fn h4c_an_episode_with_the_shape_of_its_picture_is_of_one_season() {
    let r = rig();
    let one = "Show/Season 01/Show - 01 [16x9].mkv";
    let (_d, show, paths) = show_at(&r, "Show", &[(1, one), TWO]);
    let p = look(&r, show).await;
    let seasons: Vec<_> = p.parts.iter().map(|x| x.season).collect();
    assert_eq!(seasons, [Some(1), Some(2)], "{p:?}");
    let done = delete_ticked(&r, show, |x| x.season == Some(1)).await;
    assert!(!there(&paths[0]) && there(&paths[1]), "{done:?}");
}

/// Sonarr reads nothing in `Season 2 season`: with one digit the note of season 2 does not go with season 1.
#[tokio::test]
async fn h4d_the_note_of_a_season_folder_with_one_digit_stays() {
    let r = rig();
    let one = "Show/Season 1/Show - S01E01.mkv";
    let two = "Show/Season 2/Show - S02E01.mkv";
    let (d, show, _) = show_at(&r, "Show", &[(1, one), (2, two)]);
    put(&d.root.join("Show/Season 2/season.nfo"));
    r.world.lock().unwrap().parses = Some(|_| Value::Null);
    let p = look(&r, show).await;
    assert_eq!(ticks(&p, 1, "Season 2/season.nfo"), [false; 0], "{p:?}");
}

/// The same files as in `h1` without the shape are named and need a tick, so it is the shape alone.
#[tokio::test]
async fn h9a_without_the_shape_they_are_named() {
    let r = rig();
    let (d, show, _) = show_at(&r, "Show", &[ONE, TWO]);
    let files = [
        "Season 01/cover.jpg",
        "Season 02/Hintergrund.jpg",
        "Season 01/Show - 03.de.srt",
        "Season 02/season.nfo",
    ];
    for f in files {
        put(&d.root.join("Show").join(f));
    }
    let p = look(&r, show).await;
    for f in files {
        assert_eq!(ticks(&p, 1, f).len(), 1, "{f}: {p:?}");
    }
    assert_eq!(ticks(&p, 1, "Season 02/season.nfo"), [false]);
    assert_eq!(ticks(&p, 1, "Season 02/Hintergrund.jpg"), [true]);
}

/// Sonarr answers no question, or has no such route: every file nobody knows of is named and needs a tick.
#[tokio::test]
async fn h9b_no_answer_counts_as_may_be() {
    for missing in [true, false] {
        let r = rig();
        let (d, show, _) = show_at(&r, "Show", &[ONE, TWO]);
        put(&d.root.join("Show/clearlogo.png"));
        {
            let mut w = r.world.lock().unwrap();
            w.no_parse = missing;
            w.on_parse = Some(Box::new(|_| (500, json!({"message": "made to fail"}))));
        }
        let p = look(&r, show).await;
        assert_eq!(ticks(&p, 1, "clearlogo.png"), [true], "{missing}: {p:?}");
        let no = delete(&r, show, |x| x.season == Some(1)).await;
        assert_eq!(code(no.unwrap_err()), DeleteCode::ListUnconfirmed);
        assert!(r.changes().is_empty());
    }
}
