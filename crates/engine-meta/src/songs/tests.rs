//! Made answers only: nothing here talks to a network.

use std::path::Path;

use swiftly_net::{HttpResponse, MockTransport};

use super::*;

#[derive(Clone)]
struct Shared(Arc<MockTransport>);
impl HttpTransport for Shared {
    async fn send(
        &self,
        r: HttpRequest,
    ) -> std::result::Result<HttpResponse, swiftly_net::ErrorKind> {
        self.0.send(r).await
    }
}

fn id(n: u32) -> String {
    format!("{n:08x}-1111-4111-8111-111111111111")
}

fn songs(m: &Arc<MockTransport>, dir: &Path) -> Songs<Shared> {
    Songs::with_rate(Shared(Arc::clone(m)), dir.to_path_buf(), 1000)
}

/// A recording: `on` are releases as (group, title, type, second type, date).
fn rec(n: u32, title: &str, who: &[(u32, &str)], on: &[(u32, &str, &str, &str, &str)]) -> Value {
    json!({
        "id": id(n), "title": title, "length": 180_000,
        "artist-credit": who.iter().map(|(a, name)| json!({"name": name, "artist": {"id": id(*a), "name": name}})).collect::<Vec<_>>(),
        "releases": on.iter().map(|(g, t, kind, second, date)| json!({
            "status": "Official", "title": t, "date": date,
            "release-group": {"id": id(*g), "title": t, "primary-type": kind,
                "secondary-types": if second.is_empty() { json!([]) } else { json!([second]) }},
        })).collect::<Vec<_>>(),
    })
}

fn page(list: &[Value]) -> String {
    json!({"count": list.len(), "recordings": list}).to_string()
}

fn line(n: Option<u32>, title: &str, who: &str, artists: &[u32], count: u64) -> Value {
    json!({
        "recording_mbid": n.map(id), "track_name": title, "artist_name": who,
        "artist_mbids": artists.iter().map(|a| id(*a)).collect::<Vec<_>>(), "listen_count": count,
    })
}

fn stats(list: &[Value]) -> String {
    json!({"payload": {"recordings": list}}).to_string()
}

fn counts(list: &[(u32, u64)]) -> String {
    json!(
        list.iter()
            .map(|(n, c)| json!({"recording_mbid": id(*n), "total_listen_count": c}))
            .collect::<Vec<_>>()
    )
    .to_string()
}

fn titles(l: &[OutSong]) -> Vec<&str> {
    l.iter().map(|s| s.title.as_str()).collect()
}

const STATS: &str = "/1/stats/sitewide/recordings";
const COUNT: &str = "/1/popularity/recording";
const RECS: &str = "/ws/2/recording";
const LIKE: &str = "/similar-artists/json";

#[test]
fn the_single_brings_a_song_and_a_sampler_only_when_nothing_else_does() {
    let r = rec(
        1,
        "Glut",
        &[(9, "Pola")],
        &[
            (20, "Now 100", "Album", "Compilation", "2020-01-01"),
            (21, "Fjord", "Album", "", "2021-03-01"),
            (22, "Glut", "Single", "", "2021-01-01"),
            (23, "Glut (Remixe)", "Single", "Remix", "2020-06-01"),
        ],
    );
    let p = pick_release(&r).unwrap();
    assert_eq!((p.mbid, p.year), (id(22), Some(2021)));
    assert_eq!(p.primary_type.as_deref(), Some("Single"));
    let only = rec(
        1,
        "Glut",
        &[],
        &[
            (20, "Now 100", "Album", "Compilation", "2020-01-01"),
            (21, "Fjord", "Album", "", "2021-03-01"),
        ],
    );
    assert_eq!(pick_release(&only).unwrap().mbid, id(21));
    assert_eq!(pick_release(&rec(1, "Glut", &[], &[])), None);
}

#[test]
fn one_song_is_one_line_and_one_band_does_not_fill_a_chart() {
    assert_eq!(song_key("Lied (Feat. Jo)"), song_key("Lied"));
    assert_eq!(song_key("Lied (clean)"), song_key("LIED"));
    assert_ne!(song_key("Lied (live)"), song_key("Lied"));
    assert_ne!(song_key("(Feat"), "");
    let heard = parse_heard(
        &serde_json::from_str(&stats(&[
            line(Some(1), "Eins", "Band", &[9], 100),
            line(None, "Eins", "Band", &[], 90),
            line(Some(2), "Zwei", "Band", &[9], 80),
            line(Some(3), "Drei", "Band", &[9], 70),
            line(Some(4), "Vier", "Andere", &[8], 150),
            line(None, "Ohne Nummer", "Niemand", &[], 500),
            json!({"track_name": "", "artist_name": "x"}),
        ]))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        titles(&chart_of(&heard, &HashMap::new(), &HashMap::new())),
        ["Eins", "Vier", "Zwei"]
    );
}

#[tokio::test]
async fn the_most_heard_songs_of_an_artist_come_first_each_once_with_everybody_on_them() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route(
                RECS,
                200,
                &page(&[
                    rec(
                        1,
                        "Leise",
                        &[(9, "Pola")],
                        &[(20, "Leise", "Single", "", "2020")],
                    ),
                    rec(
                        2,
                        "Laut",
                        &[(9, "Pola"), (8, "Jo")],
                        &[(21, "Laut", "Single", "", "2021")],
                    ),
                ]),
            )
            .route(
                RECS,
                200,
                &page(&[
                    rec(
                        3,
                        "Laut",
                        &[(9, "Pola")],
                        &[(30, "Album", "Album", "", "2022")],
                    ),
                    rec(
                        4,
                        "Nie gehört",
                        &[(9, "Pola")],
                        &[(30, "Album", "Album", "", "2022")],
                    ),
                ]),
            )
            // What only the statistics knew is looked up as well.
            .route(
                RECS,
                200,
                &page(&[rec(
                    5,
                    "Weltbekannt",
                    &[(9, "Pola")],
                    &[(31, "Weltbekannt", "Single", "", "2024")],
                )]),
            )
            .route(COUNT, 200, &counts(&[(1, 50), (2, 40), (3, 30)]))
            .route(
                STATS,
                200,
                &stats(&[
                    line(Some(5), "Weltbekannt", "Pola", &[9], 1000),
                    line(Some(6), "Fremd", "Wer", &[7], 9000),
                ]),
            )
            .route(
                STATS,
                200,
                &stats(&[line(Some(1), "Leise", "Pola", &[9], 1)]),
            ),
    );
    let s = songs(&m, dir.path());
    let got = s.popular(&id(9)).await.unwrap();
    assert_eq!(titles(&got), ["Weltbekannt", "Laut", "Leise"]);
    let names: Vec<_> = got[1].artists.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Pola", "Jo"]);
    assert_eq!(
        got[1].on.as_ref().unwrap().primary_type.as_deref(),
        Some("Single")
    );
    assert_eq!(got[0].on.as_ref().unwrap().mbid, id(31));
    // Kept: the second look asks nobody, also after a restart.
    let n = m.requests().len();
    assert_eq!(s.popular(&id(9)).await.unwrap(), got);
    assert_eq!(songs(&m, dir.path()).popular(&id(9)).await.unwrap(), got);
    assert_eq!(m.requests().len(), n);
    // Nothing but ids goes out, and never to the list that wants an account.
    for r in m.requests() {
        assert!(["musicbrainz.org", LB_HOST].contains(&r.url.host_str().unwrap()));
        assert!(!r.url.path().contains("top-recordings-for-artist"));
    }
}

#[tokio::test]
async fn an_old_answer_stands_while_nobody_answers_and_nobody_is_asked_all_the_time() {
    let dir = tempfile::tempdir().unwrap();
    let ok = json!([{"artist_mbid": id(9), "name": "Self"}, {"artist_mbid": id(8), "name": "Jo", "comment": "Kiel"}, {"artist_mbid": "x", "name": "Bad"}]).to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(LIKE, 200, &ok)
            .route(LIKE, 500, "")
            .route(LIKE, 200, "[]"),
    );
    let s = songs(&m, dir.path());
    let first = s.similar(&id(9)).await.unwrap();
    assert_eq!(first.len(), 1, "never the artist itself");
    assert_eq!(first[0].disambiguation.as_deref(), Some("Kiel"));
    // It gets old.
    s.0.write(&format!("similar-{}", id(9)), 1, &first).await;
    assert_eq!(s.similar(&id(9)).await.unwrap(), first);
    for _ in 0..200 {
        if m.requests().len() == 2 && s.0.cooling(&format!("similar-{}", id(9))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for _ in 0..3 {
        assert_eq!(s.similar(&id(9)).await.unwrap(), first);
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(m.requests().len(), 2, "after a failed ask there is a pause");
}

#[tokio::test]
async fn no_internet_is_an_error_at_once_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(MockTransport::new().route(STATS, 503, ""));
    let s = songs(&m, dir.path());
    assert!(s.charts(ChartRange::Week).await.is_err());
    assert!(s.charts(ChartRange::Week).await.is_err());
    assert_eq!(m.requests().len(), 1);
}

#[tokio::test]
async fn too_many_requests_stop_every_question_to_listenbrainz() {
    let dir = tempfile::tempdir().unwrap();
    let mut busy = HttpResponse::new(429, "");
    busy.headers
        .push(("x-ratelimit-reset-in".into(), "60".into()));
    let m = Arc::new(MockTransport::new().route_response(LIKE, busy));
    let s = songs(&m, dir.path());
    assert!(s.similar(&id(1)).await.is_err());
    assert!(s.similar(&id(2)).await.is_err());
    assert!(s.charts(ChartRange::Week).await.is_err());
    assert_eq!(m.requests().len(), 1);
}

#[tokio::test]
async fn a_chart_stands_without_musicbrainz_and_a_song_is_looked_up_when_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route(
                STATS,
                200,
                &stats(&[line(Some(1), "Eins", "Pola & Jo", &[9, 8], 5)]),
            )
            .route(RECS, 500, "")
            .route(
                &format!("{RECS}/{}", id(1)),
                200,
                &rec(
                    1,
                    "Eins",
                    &[(9, "Pola"), (8, "Jo")],
                    &[(20, "Eins", "EP", "", "2020")],
                )
                .to_string(),
            ),
    );
    let s = songs(&m, dir.path());
    let c = s.charts(ChartRange::Week).await.unwrap();
    assert_eq!(
        (c[0].on.is_none(), c[0].artists[0].mbid.is_none()),
        (true, true)
    );
    let one = s.song(&id(1)).await.unwrap().unwrap();
    assert_eq!(one.artists.len(), 2);
    assert_eq!(one.on.unwrap().primary_type.as_deref(), Some("EP"));
}

#[tokio::test]
async fn a_search_puts_the_song_people_mean_first() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route(
                RECS,
                200,
                &page(&[
                    rec(
                        1,
                        "Glut (Pola x Jo)",
                        &[(7, "DJ")],
                        &[(31, "Mehr", "Single", "", "2020")],
                    ),
                    // On no release at all: nobody could bring it.
                    rec(4, "Glut", &[(6, "Pola Nord")], &[]),
                    rec(
                        2,
                        "Glut",
                        &[(9, "Pola")],
                        &[(30, "Album", "Album", "", "2022")],
                    ),
                    rec(
                        3,
                        "Glut",
                        &[(9, "Pola")],
                        &[(22, "Glut", "Single", "", "2021")],
                    ),
                ]),
            )
            .route(COUNT, 200, &counts(&[(2, 40), (3, 500)])),
    );
    let s = songs(&m, dir.path());
    let got = s.find("glut  pola\"").await.unwrap();
    assert_eq!(titles(&got), ["Glut", "Glut (Pola x Jo)"]);
    assert_eq!(got[0].on.as_ref().unwrap().mbid, id(22));
    let asked = m.requests().len();
    s.find("GLUT pola\"").await.unwrap();
    assert_eq!(m.requests().len(), asked, "the same words are asked once");
    assert!(s.find("x").await.is_err());
    // After a restart as well, and no file says what somebody typed.
    let down = Arc::new(MockTransport::new());
    let again = songs(&down, dir.path()).find("glut pola\"").await;
    assert_eq!(again.unwrap(), got);
    assert!(down.requests().is_empty());
    for f in std::fs::read_dir(dir.path().join("found")).unwrap() {
        let f = f.unwrap();
        let name = f.file_name().into_string().unwrap().to_lowercase();
        let text = std::fs::read_to_string(f.path()).unwrap().to_lowercase();
        assert!(
            !name.contains("glut") && !text.contains("glut pola"),
            "{name}"
        );
    }
}

fn people_named(list: &[(u32, &str)]) -> String {
    json!({"artists": list.iter().map(|(n, name)| json!({"id": id(*n), "name": name})).collect::<Vec<_>>()})
        .to_string()
}

fn by(songs: &[(&str, u64)], albums: &[&str]) -> KnownBy {
    KnownBy {
        songs: songs
            .iter()
            .map(|(t, s)| ((*t).into(), Some(s * 1000)))
            .collect(),
        albums: albums.iter().map(|a| (*a).into()).collect(),
    }
}

const NAMES: &str = "/ws/2/artist";

/// Two called Jo: one made "Glut" and "Fjord" (on "Nord"), the other "Glut", too.
fn two_named_jo() -> Arc<MockTransport> {
    let on: &[(u32, &str, &str, &str, &str)] = &[(30, "Nord", "Album", "", "2020")];
    Arc::new(
        MockTransport::new()
            .route(
                NAMES,
                200,
                &people_named(&[(8, "Jo"), (5, "JO"), (7, "Jo Jo")]),
            )
            .route(
                RECS,
                200,
                &page(&[
                    rec(1, "Glut", &[(8, "Jo")], on),
                    rec(2, "Fjord", &[(8, "Jo")], on),
                ]),
            )
            .route(RECS, 200, &page(&[rec(3, "Glut", &[(5, "Jo")], &[])])),
    )
}

#[tokio::test]
async fn somebody_without_an_id_is_known_by_what_they_made_and_never_guessed() {
    for (known, who) in [
        (by(&[("Glut", 180), ("Fjord", 181)], &[]), None),
        (by(&[("Glut", 180), ("Fjord", 181)], &["Nord"]), Some(id(8))),
        (by(&[("Glut", 180)], &[]), None),
        (by(&[("Intro", 180)], &[]), None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let m = two_named_jo();
        let s = songs(&m, dir.path());
        assert_eq!(
            s.person("jo", known.clone()).await.unwrap(),
            who,
            "{known:?}"
        );
        // What is in the library stays here: only the name and ids go out.
        for r in m.requests() {
            let q = r.url.query().unwrap_or_default();
            assert!(!q.contains("Glut") && !q.contains("Fjord"), "{q}");
        }
        let n = m.requests().len();
        assert_eq!(s.person("jo", known).await.unwrap(), who);
        assert_eq!(m.requests().len(), n, "asked once");
    }
}

#[tokio::test]
async fn one_song_is_enough_only_for_the_only_one_of_that_name_with_a_telling_title() {
    for (title, long, found) in [
        ("Tief im Norden", 180, true),
        ("Tief im Norden", 190, false),
        ("Norden", 180, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let theirs = [rec(1, title, &[(8, "Jo")], &[])];
        let m = Arc::new(
            MockTransport::new()
                .route(NAMES, 200, &people_named(&[(8, "Jo")]))
                .route(RECS, 200, &page(&theirs)),
        );
        let got = songs(&m, dir.path())
            .person("Jo", by(&[(title, long)], &[]))
            .await
            .unwrap();
        assert_eq!(got, found.then(|| id(8)), "{title} {long}");
    }
}

/// Two recordings of one song: the one people hear is on the album, the other on the single.
fn two_recordings() -> Vec<Value> {
    vec![
        rec(
            2,
            "Glut",
            &[(9, "Pola")],
            &[(30, "Fjord", "Album", "", "2022")],
        ),
        rec(
            3,
            "Glut",
            &[(9, "Pola")],
            &[(22, "Glut", "Single", "", "2021")],
        ),
    ]
}

#[tokio::test]
async fn the_sheet_of_a_song_asks_for_what_its_row_said() {
    for search in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let alone = &two_recordings()[0];
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("{RECS}/{}", id(2)), 200, &alone.to_string())
                .route(RECS, 200, &page(&two_recordings()))
                .route(COUNT, 200, &counts(&[(2, 500), (3, 40)]))
                .route(STATS, 200, &stats(&[])),
        );
        let s = songs(&m, dir.path());
        let row = if search {
            s.find("glut pola").await.unwrap()
        } else {
            s.popular(&id(9)).await.unwrap()
        };
        assert_eq!((row.len(), &row[0].mbid), (1, &id(2)));
        assert_eq!(row[0].on.as_ref().unwrap().mbid, id(22));
        let sheet = s.song(&id(2)).await.unwrap().unwrap();
        assert_eq!(sheet.on, row[0].on, "search: {search}");
    }
}

#[tokio::test]
async fn a_remix_or_bootleg_single_never_stands_before_the_right_album() {
    let mut bootleg = rec(
        4,
        "Glut",
        &[(9, "Pola")],
        &[(24, "Glut", "Single", "", "2019")],
    );
    bootleg["releases"][0]["status"] = json!("Bootleg");
    for wrong in [
        rec(
            4,
            "Glut",
            &[(9, "Pola")],
            &[(24, "Glut", "Single", "Remix", "2019")],
        ),
        rec(
            4,
            "Glut",
            &[(9, "Pola")],
            &[(24, "Glut", "Single", "Live", "2019")],
        ),
        bootleg,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(RECS, 200, &page(&[wrong, two_recordings().remove(0)]))
                .route(COUNT, 200, &counts(&[(4, 900), (2, 40)])),
        );
        let got = songs(&m, dir.path()).find("glut").await.unwrap();
        let on = got[0].on.as_ref().unwrap();
        assert_eq!((&*on.title, got.len()), ("Fjord", 1));
        assert!(got[0].also.contains(&id(24)));
    }
}

#[tokio::test]
async fn the_address_without_terms_is_only_asked_when_the_owner_switched_it_on() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(MockTransport::new());
    assert!(!songs(&m, dir.path()).knows_similar());
    assert!(songs(&m, dir.path()).with_similar(true).knows_similar());
}

/// `n` plays each of `who`, with the cover of release `cover`.
fn covered(n: u32, title: &str, who: &str, artist: u32, count: u64, cover: Option<u32>) -> Value {
    let mut v = line(Some(n), title, who, &[artist], count);
    if let Some(c) = cover {
        v["caa_id"] = json!(44);
        v["caa_release_mbid"] = json!(id(c));
    }
    v
}

fn fans_of(list: &[(u32, u64, u64)]) -> String {
    json!(
        list.iter()
            .map(|(n, plays, people)| json!({"recording_mbid": id(*n), "total_listen_count": plays, "total_user_count": people}))
            .collect::<Vec<_>>()
    )
    .to_string()
}

const WHO: &str = "/1/metadata/artist/";

/// The fans of one band and its members fill the statistics; everybody else is heard by more people.
fn fan_week() -> MockTransport {
    MockTransport::new()
        .route(
            STATS,
            200,
            &stats(&[
                covered(1, "Band A", "Band", 9, 9000, Some(50)),
                covered(2, "Band B", "Band", 9, 8000, None),
                covered(3, "Solo A", "Mia", 8, 7000, None),
                covered(4, "Solo B", "Mia", 8, 6900, None),
                covered(5, "Solo C", "Ida", 7, 6800, None),
                covered(6, "Hit", "Pola", 6, 500, Some(51)),
                covered(7, "Song", "Jo", 5, 400, Some(52)),
            ]),
        )
        // MusicBrainz sheds its searches.
        .route(RECS, 503, "")
}

#[tokio::test]
async fn a_chart_shows_the_covers_the_statistics_name_without_musicbrainz() {
    let dir = tempfile::tempdir().unwrap();
    let c = songs(&Arc::new(fan_week()), dir.path())
        .charts(ChartRange::Week)
        .await
        .unwrap();
    let hit = c.iter().find(|s| s.title == "Hit").unwrap();
    let v = serde_json::to_value(hit).unwrap();
    assert_eq!(v["cover"], json!(id(51)));
}

#[tokio::test]
async fn a_chart_goes_by_people_and_counts_a_band_and_its_members_once() {
    let dir = tempfile::tempdir().unwrap();
    let entry = |n: u32| json!({"artist_mbid": id(n), "rels": {"wikidata": format!("https://www.wikidata.org/wiki/Q{n}")}});
    let member = |of: &str, left: bool| {
        let mut c = json!({"rank": "normal", "mainsnak": {"datavalue": {"value": {"id": of}}}});
        if left {
            c["qualifiers"] = json!({"P582": [{}]});
        }
        json!({"claims": {"P463": [c]}})
    };
    let m = Arc::new(
        fan_week()
            // Of 5 nobody counted the people yet: it is played like the others of nobody known.
            .route(
                COUNT,
                200,
                &fans_of(&[
                    (1, 90_000, 300),
                    (2, 90_000, 300),
                    (3, 90_000, 300),
                    (4, 90_000, 300),
                    (5, 90_000, 300),
                    (6, 9000, 3000),
                    (7, 9000, 3000),
                ]),
            )
            .route(
                WHO,
                200,
                &json!([entry(9), entry(8), entry(7), entry(6), entry(5)]).to_string(),
            )
            .route(
                "/w/api.php",
                200,
                &json!({"entities": {
                    "Q9": {"claims": {}}, "Q8": member("Q9", false), "Q7": member("Q9", false),
                    // Left the band: counts for herself.
                    "Q6": member("Q9", true), "Q5": member("Q77", false),
                }})
                .to_string(),
            ),
    );
    let c = songs(&m, dir.path())
        .charts(ChartRange::Week)
        .await
        .unwrap();
    assert_eq!(titles(&c), ["Hit", "Song", "Band A", "Band B"]);
    // Who plays where is kept: the chart of the month asks only for itself.
    let n = m.requests().iter().filter(|r| r.url.path() == WHO).count();
    songs(&m, dir.path())
        .charts(ChartRange::Month)
        .await
        .unwrap();
    assert_eq!(
        m.requests().iter().filter(|r| r.url.path() == WHO).count(),
        n
    );
}

#[tokio::test]
async fn wikidata_is_asked_about_ten_people_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let week: Vec<_> = (1..=24)
        .map(|n| {
            covered(
                n,
                &format!("Song {n}"),
                "Jo",
                100 + n,
                1000 - u64::from(n),
                None,
            )
        })
        .collect();
    let who: Vec<_> = (101..=124u32)
        .map(|n| json!({"artist_mbid": id(n), "rels": {"wikidata": format!("https://www.wikidata.org/wiki/Q{n}")}}))
        .collect();
    let m = Arc::new(
        MockTransport::new()
            .route(STATS, 200, &stats(&week))
            .route(WHO, 200, &json!(who).to_string())
            .route("/w/api.php", 200, r#"{"entities":{}}"#),
    );
    let _ = songs(&m, dir.path()).charts(ChartRange::Week).await;
    let few: Vec<usize> = m
        .requests()
        .iter()
        .filter_map(|r| {
            let mut q = r.url.query_pairs();
            q.find(|(k, _)| k == "ids")
                .map(|(_, v)| v.split('|').count())
        })
        .collect();
    assert_eq!(few, [10, 10, 4]);
}

/// One page of singles and nothing else.
fn singles(list: &[Value], heard: &[(u32, u64)]) -> Arc<MockTransport> {
    Arc::new(
        MockTransport::new()
            .route(RECS, 200, &page(list))
            .route(RECS, 200, &page(&[]))
            .route(COUNT, 200, &counts(heard))
            .route(STATS, 200, &stats(&[])),
    )
}

#[tokio::test]
async fn the_songs_of_an_artist_are_the_songs_and_not_their_other_versions() {
    let dir = tempfile::tempdir().unwrap();
    let on = [(20, "Leise", "Single", "", "2020")];
    let one = |n, title: &str| rec(n, title, &[(9, "Pola")], &on);
    let mut noted = one(8, "Leise");
    noted["disambiguation"] = json!("live, 2021: Kiel");
    let m = singles(
        &[
            one(1, "Leise"),
            one(2, "Leise (instrumental)"),
            one(3, "Leise (sped up)"),
            one(4, "Leise - Live"),
            one(5, "Laut (Jo Remix)"),
            one(6, "Laut (live)"),
            one(7, "Live Forever"),
            noted,
        ],
        &[
            (1, 50),
            (2, 900),
            (3, 800),
            (4, 700),
            (5, 30),
            (6, 20),
            (7, 10),
            (8, 9000),
        ],
    );
    let got = songs(&m, dir.path()).popular(&id(9)).await.unwrap();
    assert_eq!(
        titles(&got),
        ["Leise", "Laut (Jo Remix)", "Live Forever"],
        "only what exists in no other way stays a version"
    );
    assert_eq!(got[0].mbid, id(1));
}

#[tokio::test]
async fn a_song_knows_the_album_it_first_came_on() {
    let dir = tempfile::tempdir().unwrap();
    let on = [
        (20, "Leise", "Single", "", "2020"),
        (21, "Best of", "Album", "Compilation", "2019"),
        (22, "Fjord (Deluxe)", "Album", "", "2022"),
        (23, "Fjord", "Album", "", "2021"),
    ];
    let m = singles(&[rec(1, "Leise", &[(9, "Pola")], &on)], &[(1, 5)]);
    let got = songs(&m, dir.path()).popular(&id(9)).await.unwrap();
    assert_eq!(got[0].album.as_deref(), Some(&*id(23)));
    assert_eq!(
        got[0].on.as_ref().unwrap().mbid,
        id(20),
        "the single still brings it"
    );
}

#[tokio::test]
async fn a_busy_musicbrainz_names_the_time_to_ask_again_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let busy = HttpResponse::new(503, "").with_header("retry-after", "30");
    let m = Arc::new(MockTransport::new().route_response(RECS, busy));
    let s = songs(&m, dir.path());
    let mut asked = Vec::new();
    for _ in 0..2 {
        let r = s.popular(&id(9)).await;
        asked.push(m.requests().len());
        let Err(EngineError::Busy { retry_after }) = r else {
            panic!("{r:?}");
        };
        assert!(retry_after > Duration::from_secs(25) && retry_after <= Duration::from_secs(30));
    }
    assert_eq!(
        asked[0], asked[1],
        "nobody is asked before the time is over"
    );
    let all = m.requests();
    let brainz = all.iter().filter(|r| r.url.path().ends_with(RECS));
    assert_eq!(brainz.count(), 1);
}

#[tokio::test]
async fn an_account_that_is_wanted_is_no_matter_of_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route(RECS, 200, &page(&[rec(1, "Leise", &[(9, "Pola")], &[])]))
            .route(COUNT, 401, ""),
    );
    let s = songs(&m, dir.path());
    for _ in 0..2 {
        let r = s.popular(&id(9)).await;
        assert!(matches!(r, Err(EngineError::External { .. })), "{r:?}");
    }
    let n = m
        .requests()
        .iter()
        .filter(|r| r.url.path() == COUNT)
        .count();
    assert_eq!(n, 1, "and not asked at every look");
}

/// Answers of [`MockTransport`], each after a while.
#[derive(Clone)]
struct Slowly(Arc<MockTransport>, Duration);
impl HttpTransport for Slowly {
    async fn send(
        &self,
        r: HttpRequest,
    ) -> std::result::Result<HttpResponse, swiftly_net::ErrorKind> {
        tokio::time::sleep(self.1).await;
        self.0.send(r).await
    }
}

#[tokio::test(start_paused = true)]
async fn the_first_songs_are_shown_while_the_others_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let one = |n, title: &str| rec(n, title, &[(9, "Pola")], &[(20, "X", "Single", "", "2020")]);
    let m = Arc::new(
        MockTransport::new()
            .route(RECS, 200, &page(&[one(1, "Leise")]))
            .route(RECS, 200, &page(&[one(2, "Laut")]))
            .route(COUNT, 200, &counts(&[(1, 5), (2, 50)]))
            .route(STATS, 200, &stats(&[])),
    );
    let s = Songs::with_rate(
        Slowly(Arc::clone(&m), Duration::from_secs(1)),
        dir.path().to_path_buf(),
        1000,
    );
    let first = s.popular_so_far(&id(9)).await.unwrap();
    assert_eq!((titles(&first.songs), first.whole), (vec!["Leise"], false));
    let all = s.popular(&id(9)).await.unwrap();
    assert_eq!(titles(&all), ["Laut", "Leise"]);
    // Somebody who did not wait for the first ones finds them at the next look.
    let other = id(7);
    let look = s.popular_so_far(&other);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), look)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!s.popular_so_far(&other).await.unwrap().whole);
    s.popular(&other).await.unwrap();
    assert!(lock(&s.0.running).is_empty() && lock(&s.0.early).is_empty());
    let now = s.popular_so_far(&id(9)).await.unwrap();
    assert_eq!((now.songs, now.whole), (all, true));
}

#[tokio::test]
async fn a_search_looks_at_the_words_first_and_at_the_listens_then() {
    let dir = tempfile::tempdir().unwrap();
    let on = [(20, "X", "Single", "", "2020")];
    let m = Arc::new(
        MockTransport::new()
            .route(
                RECS,
                200,
                &page(&[
                    rec(1, "Other Thing", &[(9, "Pola")], &on),
                    rec(2, "Glut", &[(9, "Pola")], &on),
                    rec(3, "Glut", &[(8, "Jo")], &on),
                ]),
            )
            .route(COUNT, 200, &counts(&[(1, 99_999), (2, 5), (3, 50)])),
    );
    let s = songs(&m, dir.path());
    let got = s.find("pola glut").await.unwrap();
    let ids: Vec<&str> = got.iter().map(|s| s.mbid.as_str()).collect();
    assert_eq!(ids, [id(2), id(3), id(1)]);
}

#[tokio::test]
async fn a_mistyped_word_is_looked_for_with_slips_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let on = [(20, "X", "Single", "", "2020")];
    let m = Arc::new(
        MockTransport::new()
            .route(RECS, 200, &page(&[rec(1, "Bohemien", &[(9, "Jo")], &on)]))
            .route(
                RECS,
                200,
                &page(&[rec(2, "Bohemian Rhapsody", &[(8, "Queen")], &on)]),
            )
            .route(COUNT, 200, &counts(&[])),
    );
    let got = songs(&m, dir.path())
        .find("bohemien rapsody queen")
        .await
        .unwrap();
    assert_eq!(titles(&got), ["Bohemian Rhapsody", "Bohemien"]);
    let loose = "(recording:bohemien~2 OR artist:bohemien~2) AND (recording:rapsody~1 OR artist:rapsody~1) \
         AND (recording:queen~1 OR artist:queen~1) AND status:official AND primarytype:single AND primarytype:album";
    let asked = |r: &swiftly_net::HttpRequest| r.url.query_pairs().any(|(_, v)| v == loose);
    assert!(m.requests().iter().any(asked));
}

/// MusicBrainz sheds everything; the titles of the singles are enough for a first list.
#[tokio::test(start_paused = true)]
async fn the_songs_of_an_artist_come_from_their_singles_while_musicbrainz_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let group =
        |n: u32, title: &str, kind: &str| json!({"mbid": id(n), "name": title, "type": kind});
    let found = |n: u32, title: &str| json!({"recording_mbid": id(n), "recording_name": title});
    let fact = |title: &str, who: u32| {
        json!({"recording": {"name": title, "length": 200_000},
            "artist": {"artists": [{"artist_mbid": id(who), "name": "Pola"}]},
            "release": {"release_group_mbid": id(40), "name": title, "year": 2020}})
    };
    let artist = json!([{"name": "Pola", "release_group": [
        group(21, "Glut", "Single"), group(22, "Fjord / Nebel", "Single"), group(23, "Glut (Remix)", "Single")]}]);
    let shed = HttpResponse::new(503, "").with_header("retry-after", "1");
    let labs = json!([
        found(1, "Glut"),
        found(2, "Fjord"),
        found(3, "Glut (live)"),
        found(4, "Glut")
    ]);
    let facts = json!({id(1): fact("Glut", 9), id(2): fact("Fjord", 9), id(4): fact("Glut", 8)});
    let heard = json!([{"recording_mbid": id(1), "total_listen_count": 5},
        {"recording_mbid": id(2), "total_listen_count": 50}]);
    let m = Arc::new(
        MockTransport::new()
            .route("/1/metadata/artist/", 200, &artist.to_string())
            .route("/1/popularity/release-group", 200, "[]")
            .route("/recording-search/json", 200, &labs.to_string())
            .route("/1/metadata/recording/", 200, &facts.to_string())
            .route(COUNT, 200, &heard.to_string())
            .route_response(RECS, shed),
    );
    let s = Songs::with_rate(Shared(Arc::clone(&m)), dir.path().to_path_buf(), 1);
    // Somebody clicked through other artists just before: late is better than nothing.
    for _ in 0..30 {
        s.0.labs("Pola").await.unwrap();
    }
    let first = s.popular_so_far(&id(9)).await.unwrap();
    assert_eq!(titles(&first.songs), ["Fjord", "Glut"]);
    assert!(!first.whole);
    assert_eq!(titles(&s.popular(&id(9)).await.unwrap()), ["Fjord", "Glut"]);
    let asked = m.requests();
    let labs = asked
        .iter()
        .filter(|r| r.url.path().ends_with("/recording-search/json"));
    assert_eq!(labs.count(), 30 + 3, "both sides, and no remix");
    // Kept, also after a restart.
    let down = Arc::new(MockTransport::new());
    let kept = songs(&down, dir.path()).popular(&id(9)).await.unwrap();
    assert_eq!(titles(&kept), ["Fjord", "Glut"]);
}

#[tokio::test]
async fn the_album_of_the_same_name_tells_which_single_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let group =
        |n: u32, title: &str, kind: &str| json!({"mbid": id(n), "name": title, "type": kind});
    let heard = |n: u32, c: u32| json!({"release_group_mbid": id(n), "total_listen_count": c});
    let counts = json!([heard(21, 50), heard(22, 1), heard(23, 900), heard(24, 400)]);
    let m = Arc::new(MockTransport::new().route(
        "/1/popularity/release-group",
        200,
        &counts.to_string(),
    ));
    let groups = json!([
        group(21, "Glut", "Single"),
        group(22, "Fjord", "Single"),
        group(23, "Fjord", "Album"),
        group(24, "Nebel", "Album")
    ]);
    let s = songs(&m, dir.path());
    let titles = s.0.heard_titles(&groups).await.ok().unwrap();
    assert_eq!(titles, ["Fjord", "Glut", "Nebel"]);
}

#[tokio::test]
async fn a_check_for_browsers_is_a_no_and_nobody_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let check = HttpResponse::new(200, "<!DOCTYPE html><title>Verifying your browser</title>")
        .with_header("content-type", "text/html; charset=utf-8");
    let m = Arc::new(MockTransport::new().route_response("/1/metadata/artist/", check));
    let s = songs(&m, dir.path());
    let first = Arc::clone(&s.0).known_by_singles(&id(9)).await;
    assert!(first.is_err_and(|m| m.0.is_some()));
    for _ in 0..3 {
        assert!(Arc::clone(&s.0).known_by_singles(&id(9)).await.is_err());
        assert!(s.0.labs("Pola").await.is_err());
    }
    assert_eq!(m.requests().len(), 1);
}
