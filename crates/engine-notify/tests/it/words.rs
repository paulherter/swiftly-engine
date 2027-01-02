//! What a notice says. The German lines are the ones of `web/src/lib/notices.ts` (its test holds
//! the same cases), so the bell in the web and the phone agree.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::NotifyEvent as E;
use engine_notify::{Lang, words};
use serde_json::{Value, json};

fn de(e: E, args: Value) -> (String, String) {
    let w = words(e, &args, Lang::De);
    (w.title, w.sub)
}

fn pair(title: &str, sub: &str) -> (String, String) {
    (title.into(), sub.into())
}

#[test]
fn the_words_are_those_of_the_web() {
    assert_eq!(
        de(E::RequestAvailable, json!({"title": "Dune"})),
        pair("„Dune“ ist jetzt da", "")
    );
    let ahead = |day: &str| json!({"title": "Dune", "notOut": day});
    assert_eq!(
        de(E::RequestApproved, ahead("2027-03-04")),
        pair("„Dune“ ist freigegeben", "Erscheint am 4. März 2027")
    );
    assert_eq!(
        words(E::RequestApproved, &ahead("2027-03-04"), Lang::En).sub,
        "Out on March 4, 2027"
    );
    assert_eq!(de(E::RequestApproved, ahead("")).1, "Noch nicht erschienen");
    assert_eq!(
        de(
            E::MusicRequestDeclined,
            json!({"title": "Kid A", "artist": "Radiohead"})
        ),
        pair("„Kid A“ wurde abgelehnt", "Radiohead")
    );
    assert_eq!(
        de(
            E::RequestFailed,
            json!({"title": "Dune", "reason": "Kein Download gefunden."})
        ),
        pair("„Dune“ hat nicht geklappt", "Kein Download gefunden.")
    );
    assert_eq!(
        de(
            E::NewEpisode,
            json!({"title": "Severance", "subtitle": "Hello", "season": 2, "episode": 3})
        ),
        pair("Neue Folge: Severance", "S2 · F3 · Hello")
    );
    assert_eq!(
        de(
            E::NewAlbum,
            json!({"title": "Brand New", "artist": "Band", "count": 1})
        ),
        pair("Neues Album: Brand New", "Band")
    );
    assert_eq!(
        de(
            E::NewAlbum,
            json!({"title": "Brand New", "artist": "Band", "count": 3})
        ),
        pair("Neue Alben von Band", "3 Alben")
    );
    assert_eq!(
        de(E::IssueCreated, json!({})),
        pair("Neues Problem: Ohne Titel", "")
    );
    // Arguments of another shape never break a notice.
    assert_eq!(
        de(E::NewEpisode, json!(["x"])),
        pair("Neue Folge: Ohne Titel", "")
    );
}

#[test]
fn who_needs_a_link_is_named_in_both_languages() {
    let two = json!({"count": 2, "names": "Anna, Ben"});
    let one = json!({"count": 1, "names": "Anna"});
    assert_eq!(
        de(E::PasswordNeeded, two.clone()),
        pair("2 Personen brauchen einen Einladungslink", "Anna, Ben")
    );
    let en = |v| {
        let w = words(E::PasswordNeeded, v, Lang::En);
        (w.title, w.sub)
    };
    assert_eq!(
        en(&two),
        pair("2 people need an invitation link", "Anna, Ben")
    );
    assert_eq!(
        en(&one),
        pair("One person needs an invitation link", "Anna")
    );
}

#[test]
fn every_notice_event_has_its_own_words_in_both_languages() {
    let args = json!({"title": "Dune", "version": "1.2"});
    let general = |l| words(E::ItemAdded, &args, l).title;
    for e in E::NOTICE_EVENTS
        .into_iter()
        .chain([E::Test, E::PasswordNeeded, E::AccountRefused])
    {
        let (d, n) = (words(e, &args, Lang::De), words(e, &args, Lang::En));
        assert_ne!(d.title, general(Lang::De), "{e:?}");
        assert_ne!(n.title, general(Lang::En), "{e:?}");
        assert_ne!(d.title, n.title, "{e:?}");
    }
}

/// A plugin speaks under its own name: what it says can not look like a word of the server.
#[test]
fn a_plugin_speaks_under_its_own_name() {
    let args = json!({"plugin": "Watched films", "text": "Done"});
    for l in [Lang::De, Lang::En] {
        let w = words(E::PluginMessage, &args, l);
        assert_eq!(
            (w.title.as_str(), w.sub.as_str()),
            ("Watched films", "Done")
        );
    }
}

#[test]
fn a_language_tag_is_german_or_english() {
    for (tag, lang) in [
        ("de", Lang::De),
        ("DE-at", Lang::De),
        ("de_CH", Lang::De),
        ("en-GB", Lang::En),
        ("den", Lang::En),
        ("fr", Lang::En),
    ] {
        assert_eq!(Lang::of(tag), lang, "{tag}");
    }
}
