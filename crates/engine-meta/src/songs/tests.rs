//! Made answers only: nothing here talks to a network.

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
    assert_eq!(titles(&chart_of(&heard)), ["Eins", "Vier", "Zwei"]);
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
                    rec(1, "Glut (Pola x Jo)", &[(7, "DJ")], &[]),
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
    s.find("GLUT pola\"").await.unwrap();
    assert_eq!(m.requests().len(), 2);
    assert!(s.find("x").await.is_err());
    assert!(
        std::fs::read_dir(dir.path()).unwrap().next().is_none(),
        "the words of a search are not written down"
    );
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
