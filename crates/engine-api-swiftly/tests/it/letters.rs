//! `GET /items/letters`: the A-Z strip of a list, with the Player's letter rules (umlauts fold into their letter,
//! digits share "#") and `first` offsets that point at the right row of `GET /items`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{get, world};

#[tokio::test]
async fn letters_point_at_the_first_title_of_each_letter() {
    let w = world();
    let t = w.login("alice").await;
    let mut titles: Vec<String> = (0..40).map(|n| format!("Bravo {n:02}")).collect();
    titles.extend(
        ["Ärger", "Apfel", "Zorro", "1917", "Yoga"]
            .iter()
            .map(|s| (*s).to_owned()),
    );
    w.add_movies(&titles);

    let r = w
        .send(get("/items/letters?kind=movie&recursive=true").token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(v["shown"], true);
    let entries = v["entries"].as_array().unwrap();
    let letters: Vec<&str> = entries
        .iter()
        .map(|e| e["letter"].as_str().unwrap())
        .collect();
    assert!(
        !letters.contains(&"\u{c4}"),
        "umlaut has no own entry: {letters:?}"
    );
    for l in ["#", "A", "B", "Y", "Z"] {
        assert!(letters.contains(&l), "{l} missing in {letters:?}");
    }
    assert_eq!(letters.first(), Some(&"#"));

    // The offset of a letter is the row of its first title in the plain list.
    let list = w
        .send(get("/items?kind=movie&recursive=true&limit=500").token(&t))
        .await
        .json();
    let items = list["items"].as_array().unwrap();
    assert_eq!(v["total"].as_u64().unwrap() as usize, items.len());
    let at = |l: &str| {
        let e = entries.iter().find(|e| e["letter"] == l).unwrap();
        items[e["first"].as_u64().unwrap() as usize]["title"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(at("Z"), "Zorro");
    assert_eq!(at("Y"), "Yoga");
    assert_eq!(at("#"), "1917");
    assert!(
        ["Apfel", "Ärger"].contains(&at("A").as_str()),
        "{}",
        at("A")
    );
}

#[tokio::test]
async fn a_short_list_gets_no_strip() {
    let w = world();
    let t = w.login("alice").await;
    w.add_movies(&["Alpha".to_owned(), "Beta".to_owned()]);
    let v = w
        .send(get("/items/letters?kind=movie&recursive=true").token(&t))
        .await
        .json();
    assert_eq!(v["shown"], false);
}

#[tokio::test]
async fn letters_need_a_token_and_a_known_kind() {
    let w = world();
    let r = w.send(get("/items/letters?kind=movie")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let t = w.login("alice").await;
    let r = w.send(get("/items/letters?kind=nonsense").token(&t)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}
