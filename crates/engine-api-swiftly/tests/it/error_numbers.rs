//! The error numbers: `docs/error-codes.json` (the website is made from it), the table of the server and the words it really
//! sends hold the same.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use engine_api_swiftly::error::{SENTENCES, describe};
use engine_api_swiftly::error_numbers::{NUMBERS, WITHOUT_PAGE, number, number_of, page_of};
use engine_domain::EngineError;
use engine_requests::{ArrError, DeleteCode, lidarr, slskd};
use serde_json::Value;

use crate::common::{get, world};

/// `(word, case) -> number`, with every rule of the file checked on the way.
fn file() -> BTreeMap<(String, String), String> {
    let v: Value = serde_json::from_str(include_str!("../../../../docs/error-codes.json")).unwrap();
    let mut out = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for e in v["codes"].as_array().unwrap() {
        let n = e["number"].as_str().unwrap();
        assert!(seen.insert(n.to_owned()), "{n} is there twice");
        let digits = n.strip_prefix('E').unwrap();
        assert!(digits.len() == 3 && ('1'..='8').contains(&digits.chars().next().unwrap()));
        digits.parse::<u16>().unwrap();
        for lang in ["de", "en"] {
            for part in ["title", "cause", "solution"] {
                let t = e[lang][part].as_str().unwrap_or_default();
                assert!(
                    t.starts_with(char::is_uppercase) || t.starts_with("slskd"),
                    "{n} {lang} {part}: {t}"
                );
            }
        }
        let case = e["case"].as_str().unwrap_or_default();
        for w in e["words"].as_array().unwrap() {
            let key = (w.as_str().unwrap().to_owned(), case.to_owned());
            let before = out.insert(key.clone(), n.to_owned());
            assert_eq!(before, None, "{key:?} has two numbers");
        }
    }
    out
}

#[test]
fn the_file_and_the_table_hold_the_same() {
    let table: BTreeMap<_, _> = NUMBERS
        .iter()
        .map(|(w, c, n)| ((w.to_string(), c.to_string()), n.to_string()))
        .collect();
    assert_eq!(
        table.len(),
        NUMBERS.len(),
        "a word and case is in the table twice"
    );
    assert_eq!(table, file());
}

/// The website leaves some numbers out; the answer says so, and the address of the page is the one that exists.
#[test]
fn a_number_without_a_page_is_marked() {
    let v: Value = serde_json::from_str(include_str!("../../../../docs/error-codes.json")).unwrap();
    let mut without = Vec::new();
    for e in v["codes"].as_array().unwrap() {
        let n = e["number"].as_str().unwrap();
        let service = e["case"]
            .as_str()
            .unwrap_or_default()
            .split('.')
            .next()
            .unwrap();
        let listed = e["page"] != false;
        assert_eq!(
            listed,
            !["slskd", "prowlarr", "sabnzbd"].contains(&service),
            "{n}"
        );
        assert_eq!(
            page_of(Some(n)),
            if listed { None } else { Some(false) },
            "{n}"
        );
        if !listed {
            without.push(n);
        }
    }
    assert_eq!(without, WITHOUT_PAGE);
    assert_eq!(page_of(None), None);
    assert_eq!(
        v["link"],
        "https://swiftlyplayer.com/engine/docs/errors/#{number}"
    );
    assert_eq!(
        v["linkDe"],
        "https://swiftlyplayer.com/de/engine/docs/errors/#{number}"
    );
}

#[test]
fn every_word_the_server_sends_has_a_number() {
    for (word, _) in SENTENCES {
        assert!(number(word, "").is_some(), "{word} has no number");
    }
    for word in ["conflict", "starting", "service_busy"] {
        assert!(number(word, "").is_some(), "{word} has no number");
    }
    // Remarks about files that stay: they stand in a list and are never the answer to a call.
    let remarks = [
        "foreign",
        "unread",
        "other_title",
        "extra",
        "more",
        "left_there",
    ];
    for c in DeleteCode::ALL {
        let word = c.as_str();
        // These two always name their service.
        let case = match word {
            "service_silent" | "service_gone" => ".silent",
            "service_key" => ".key",
            _ => "",
        };
        for service in ["radarr", "sonarr"] {
            let case = if case.is_empty() {
                String::new()
            } else {
                format!("{service}{case}")
            };
            assert_eq!(
                number(word, &case).is_none(),
                remarks.contains(&word),
                "{word} {case}"
            );
        }
    }
}

/// The number names the service and the cause, from the very sentences `engine-requests` words.
#[test]
fn every_service_and_cause_has_its_own_number() {
    let of = |field: &str, text: String| {
        let e = EngineError::invalid(field, text);
        let (_, word, _) = describe(&e);
        number_of(&e, word).unwrap()
    };
    type Service = (&'static str, fn(&ArrError) -> String, [&'static str; 5]);
    let services: [Service; 4] = [
        (
            "radarr",
            ArrError::user_text,
            ["E501", "E502", "E503", "E504", "E505"],
        ),
        (
            "sonarr",
            ArrError::user_text,
            ["E511", "E512", "E513", "E514", "E515"],
        ),
        (
            "lidarr",
            lidarr::user_text,
            ["E601", "E602", "E603", "E604", "E605"],
        ),
        (
            "slskd",
            slskd::user_text,
            ["E611", "E612", "E613", "E614", "E615"],
        ),
    ];
    for (field, text, [silent, key, address, redirect, error]) in services {
        for (e, want) in [
            (ArrError::Network("x".into()), silent),
            (ArrError::Unauthorized, key),
            (ArrError::NotFound, address),
            (ArrError::Parse, address),
            (ArrError::Redirected, redirect),
            (ArrError::Http(500, "x".into()), error),
            (ArrError::Http(429, "x".into()), error),
        ] {
            assert_eq!(of(field, text(&e)), want, "{field}: {}", text(&e));
        }
        assert_eq!(of(field, "must start with http".into()), "E210");
    }
    assert_eq!(of("lidarr", lidarr::user_text(&lidarr::busy())), "E606");
    for (field, who, tens) in [
        ("prowlarrUrl", "Prowlarr", "E62"),
        ("sabUrl", "SABnzbd", "E63"),
    ] {
        // The sentences are private there: the source has to hold them as they are here.
        let source = include_str!("../../../engine-requests/src/music/usenet.rs");
        for (text, last) in [
            ("{who} antwortet nicht.", '1'),
            ("{who} lehnt den Schlüssel ab.", '2'),
            ("Unter dieser Adresse antwortet kein {who}.", '3'),
            ("Die Antwort passt nicht zu {who}. Stimmt die Adresse?", '3'),
            ("{who} antwortet mit Fehler {code}.", '5'),
        ] {
            assert!(
                source.contains(text),
                "usenet.rs words it differently: {text}"
            );
            let said = text.replace("{who}", who).replace("{code}", "502");
            assert_eq!(of(field, said), format!("{tens}{last}"), "{text}");
        }
        let moved = format!("{who}: {}", ArrError::Redirected.user_text());
        assert_eq!(of(field, moved), format!("{tens}4"));
    }
    for (provider, want) in [
        ("radarr", "E501"),
        ("sonarr", "E511"),
        ("seerr", "E521"),
        ("lidarr", "E601"),
        ("tmdb", "E404"),
        ("musicbrainz", "E641"),
        ("anything", "E214"),
    ] {
        let e = EngineError::External {
            provider: provider.into(),
        };
        assert_eq!(number_of(&e, "external_failed"), Some(want));
    }
}

#[test]
fn a_second_request_and_a_refused_sign_in_say_which() {
    for (e, want) in [
        (EngineError::invalid("request", "already requested"), "E534"),
        (
            EngineError::invalid("seasons", "a season is already requested"),
            "E534",
        ),
        (EngineError::invalid("title", "too long"), "E210"),
        (
            EngineError::Denied("User is not allowed access at this time."),
            "E103",
        ),
        (
            EngineError::Denied("User is not allowed access from this device."),
            "E104",
        ),
        (
            EngineError::Denied("User is at their maximum number of sessions."),
            "E105",
        ),
        (EngineError::Denied(engine_core::HOME_UNSURE), "E801"),
        (EngineError::Denied("Forbidden."), "E102"),
        (EngineError::DiskFull, "E202"),
        (EngineError::Db("x".into()), "E206"),
        (EngineError::Io("x".into()), "E207"),
    ] {
        let (_, word, _) = describe(&e);
        assert_eq!(number_of(&e, word), Some(want), "{e}");
    }
}

#[tokio::test]
async fn an_error_answer_carries_its_number_beside_the_word() {
    let w = world();
    let r = w.send(get("/me")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        (&r.json()["code"], &r.json()["number"]),
        (&"unauthorized".into(), &"E101".into())
    );
    let t = w.login("alice").await;
    let r = w
        .send(get("/items/ffffffffffffffffffffffffffffffff").token(&t))
        .await;
    let j = r.json();
    assert_eq!(
        (&j["code"], &j["number"]),
        (&"not_found".into(), &"E401".into())
    );
    assert!(j["message"].is_string() && j["requestId"].is_string());
    let r = w.send(get("/items?limit=x").token(&t)).await;
    assert_eq!(r.json()["number"], "E210");
}
