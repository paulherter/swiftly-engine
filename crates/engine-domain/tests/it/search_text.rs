use engine_domain::search_text::{TitleRow, TitleScope, TitleSearch};
use engine_domain::{Id, ItemKind};

fn row(title: &str) -> TitleRow {
    TitleRow {
        id: Id::from_bytes([1; 16]),
        kind: ItemKind::Movie,
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        artist: None,
        above: Vec::new(),
    }
}

/// The titles a search finds, best first.
fn found(q: &str, titles: &[&str], typos: bool) -> Vec<String> {
    let s = TitleSearch::new(q);
    let mut hits: Vec<(u32, &str)> = titles
        .iter()
        .filter_map(|t| s.closeness(&row(t), typos).map(|n| (n, *t)))
        .collect();
    hits.sort_unstable();
    hits.into_iter().map(|(_, t)| t.to_owned()).collect()
}

#[test]
fn the_exact_title_comes_first_then_what_begins_with_it() {
    assert_eq!(
        found(
            "alien",
            &[
                "My Alien",
                "Aliens",
                "Alien Covenant",
                "Alien",
                "Inalienable",
                "Up"
            ],
            false
        ),
        [
            "Alien",
            "Alien Covenant",
            "Aliens",
            "My Alien",
            "Inalienable"
        ]
    );
    assert_eq!(
        found("office", &["Office Space", "The Office"], false),
        ["The Office", "Office Space"]
    );
}

#[test]
fn a_title_is_found_however_it_is_written() {
    for (q, title) in [
        ("spider man", "Spider-Man"),
        ("fast and furious", "Fast & Furious"),
        ("fast und furious", "Fast & Furious"),
        ("schoene", "Schöne Bescherung"),
        ("schöne", "Schoene Bescherung"),
        ("strasse", "Die Straße"),
        ("straße", "Die Strasse"),
        ("amelie", "Amélie"),
        ("oceans eleven", "Ocean's Eleven"),
        ("matrix the", "The Matrix"),
        ("rings lord", "The Lord of the Rings"),
        ("die unendliche geschichte", "Unendliche Geschichte"),
        ("walle", "WALL·E"),
        ("$$$", "Big $$$"),
    ] {
        assert_eq!(found(q, &[title, "Something Else"], false), [title], "{q}");
    }
}

#[test]
fn a_year_picks_one_of_the_same_name() {
    let s = TitleSearch::new("Dune 2021");
    let of = |year| TitleRow {
        year: Some(year),
        ..row("Dune")
    };
    assert!(s.closeness(&of(2021), false).is_some());
    assert_eq!(s.closeness(&of(1984), false), None);
    // A number that belongs to the name is still the name.
    assert_eq!(
        found(
            "Blade Runner 2049",
            &["Blade Runner", "Blade Runner 2049"],
            false
        ),
        ["Blade Runner 2049"]
    );
}

#[test]
fn an_artist_and_a_song_together_find_the_song_but_the_name_alone_not_every_song() {
    let creep = TitleRow {
        kind: ItemKind::Track,
        above: vec!["Pablo Honey".into(), "Radiohead".into()],
        ..row("Creep")
    };
    assert!(
        TitleSearch::new("radiohead creep")
            .closeness(&creep, false)
            .is_some()
    );
    assert!(
        TitleSearch::new("creep radiohead")
            .closeness(&creep, false)
            .is_some()
    );
    assert!(
        TitleSearch::new("radiohaed crep")
            .closeness(&creep, true)
            .is_some()
    );
    assert_eq!(TitleSearch::new("radiohead").closeness(&creep, false), None);
    assert_eq!(TitleSearch::new("radiohead").closeness(&creep, true), None);
    assert_eq!(
        TitleSearch::new("muse creep").closeness(&creep, false),
        None
    );
    let guest = TitleRow {
        artist: Some("Radiohead feat. Björk".into()),
        ..creep
    };
    assert!(TitleSearch::new("bjork").closeness(&guest, false).is_some());
}

#[test]
fn small_slips_are_forgiven_and_others_are_not() {
    for (q, title) in [
        ("gladiater", "Gladiator"),
        ("intersellar", "Interstellar"),
        ("godfahter", "The Godfather"),
        ("incepton", "Inception"),
        ("spiderman", "Spider-Man: Homecoming"),
        ("breking bad", "Breaking Bad"),
        ("oceans", "Ocean's Eleven"),
        ("termin", "Terminator"),
        ("terninat", "Terminator"),
    ] {
        assert_eq!(found(q, &["Up", title, "Heat"], true), [title], "{q}");
    }
    for (q, title) in [
        ("cat", "Car"),
        ("1984", "1985"),
        ("heat", "Hero"),
        ("alien", "Aladdin"),
    ] {
        assert!(found(q, &[title], true).is_empty(), "{q}");
    }
}

#[test]
fn the_store_reads_by_the_words_that_tell_something() {
    let words = |q: &str| match TitleSearch::new(q).scope(false) {
        TitleScope::Words(w) => w,
        other => panic!("{q}: {other:?}"),
    };
    assert_eq!(words("The Lord of the Rings"), ["lord", "rings"]);
    assert_eq!(words("Dune 2021"), ["dune"]);
    assert_eq!(words("the the"), ["the"]);
    assert!(words("schoene").contains(&"schone".to_owned()));
    assert!(words("schöne").contains(&"schoene".to_owned()));
    assert!(words("strasse").contains(&"straße".to_owned()));
    assert_eq!(
        TitleSearch::new("Up").scope(false),
        TitleScope::Start("up".into())
    );
    assert_eq!(TitleSearch::new("up").scope(true), TitleScope::All);
}

/// The quick look at the letters never drops a title that is meant.
#[test]
fn other_spellings_survive_the_look_at_the_letters() {
    let row = |title: &str, artist: Option<&str>, above: &[&str]| TitleRow {
        id: engine_domain::Id::from_bytes([1; 16]),
        kind: engine_domain::ItemKind::Movie,
        title: title.to_owned(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        artist: artist.map(str::to_owned),
        above: above.iter().map(|a| (*a).to_owned()).collect(),
    };
    for (typed, title) in [
        ("interstelar", "Interstellar"),
        ("intrestellar", "Interstellar"),
        ("intersxellxr", "Interstellar"),
        ("schoener", "Schonor"),
        ("rock und rool", "Rock & Roll"),
        ("strasse", "Straße"),
        ("spiderman 2", "Spider-Man 2"),
        ("amelei", "Amélie"),
        ("le a", "The A"),
    ] {
        let found = TitleSearch::new(typed).closeness(&row(title, None, &[]), true);
        assert!(found.is_some(), "{typed} -> {title}");
    }
    let creep = row("Creep", None, &["Pablo Honey", "Radiohead"]);
    assert!(
        TitleSearch::new("radiohaed crepe")
            .closeness(&creep, true)
            .is_some()
    );
    assert!(TitleSearch::new("zyxwvu").closeness(&creep, true).is_none());
}
