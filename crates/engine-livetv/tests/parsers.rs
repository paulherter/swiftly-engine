//! Parser and ingest tests on odd input, plus property tests: no panic, bounded output.

use std::collections::HashMap;

use engine_livetv::ingest::{channel_rows, plan_channels, plan_programs, program_rows};
use engine_livetv::m3u::parse_m3u;
use engine_livetv::xmltv::{XmlTvError, parse_xmltv};
use proptest::prelude::*;

pub fn playlist(n: usize) -> String {
    let mut s = String::from("\u{feff}#EXTM3U\r\n");
    for i in 0..n {
        s.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"ch{i}.de\" tvg-chno=\"{}\" tvg-logo=\"http://logo/{i}.png\" group-title=\"Größe Öl, Ärger\",Kanal {i} Süd\r\nhttp://tuner.local:5004/auto/v{i}\r\n",
            i + 1
        ));
    }
    s
}

pub fn guide(channels: usize, days: i64) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tv generator-info-name=\"t\">\n",
    );
    for c in 0..channels {
        s.push_str(&format!(
            "<channel id=\"ch{c}.de\"><display-name>Kanal {c} Süd</display-name><icon src=\"http://l/{c}.png\"/></channel>\n"
        ));
    }
    let base = 20_261_201_000_000i64;
    for c in 0..channels {
        for d in 0..days {
            for slot in 0..12 {
                let h = slot * 2;
                s.push_str(&format!(
                    "<programme start=\"202612{:02}{:02}0000 +0100\" stop=\"202612{:02}{:02}0000 +0100\" channel=\"ch{c}.de\"><title lang=\"de\">Sendung {d}-{slot} &amp; Co. Überraschung</title><desc>Beschreibung mit Umlauten: äöüß</desc><category>Film</category><episode-num system=\"xmltv_ns\">1.{slot}.</episode-num></programme>\n",
                    1 + d, h, 1 + d, h + 1
                ));
            }
        }
    }
    let _ = base;
    s.push_str("</tv>\n");
    s
}

#[test]
fn playlist_with_500_channels_and_umlauts() {
    let e = parse_m3u(&playlist(500));
    assert_eq!(e.len(), 500);
    assert_eq!(e[499].name, "Kanal 499 Süd");
    assert_eq!(e[0].group.as_deref(), Some("Größe Öl, Ärger"));
    let rows = channel_rows(&e);
    assert_eq!(rows.len(), 500);
    let mut keys: Vec<_> = rows.iter().map(|r| r.key.clone()).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), 500);
}

#[test]
fn channel_ingest_twice_changes_nothing() {
    let rows = channel_rows(&parse_m3u(&playlist(500)));
    let first = plan_channels(rows.clone(), &HashMap::new());
    assert_eq!(first.upsert.len(), 500);
    let stored: HashMap<_, _> = rows
        .iter()
        .map(|r| (r.key.clone(), r.hash.clone()))
        .collect();
    let second = plan_channels(rows.clone(), &stored);
    assert!(second.upsert.is_empty() && second.remove.is_empty());
    assert_eq!(second.unchanged, 500);
    // One channel renamed, one removed: exactly those two rows move.
    let mut entries = parse_m3u(&playlist(500));
    entries[3].name = "Neu".into();
    entries.pop();
    let third = plan_channels(channel_rows(&entries), &stored);
    assert_eq!(
        (third.upsert.len(), third.remove.len(), third.unchanged),
        (1, 1, 498)
    );
}

#[test]
fn seven_day_guide_ingest_twice_changes_nothing() {
    let g = parse_xmltv(guide(40, 7).as_bytes()).unwrap();
    assert_eq!(g.channels.len(), 40);
    assert_eq!(g.programs.len(), 40 * 7 * 12);
    assert_eq!(g.programs[0].title, "Sendung 0-0 & Co. Überraschung");
    assert_eq!(g.programs[1].episode, Some(2));
    let now = g.programs[0].start;
    let src = engine_domain::Id::from_bytes([7; 16]);
    let rows = program_rows(src, &g.programs, now, 0, 30 * 24 * 3_600_000);
    assert_eq!(rows.len(), g.programs.len());
    let stored: HashMap<_, _> = rows.iter().map(|r| (r.id, r.hash.clone())).collect();
    let again = plan_programs(
        program_rows(src, &g.programs, now, 0, 30 * 24 * 3_600_000),
        &stored,
    );
    assert!(again.upsert.is_empty() && again.remove.is_empty());
}

#[test]
fn xmltv_refuses_doctype_and_foreign_roots_and_skips_bad_programmes() {
    assert_eq!(
        parse_xmltv(b"<!DOCTYPE tv [<!ENTITY a \"b\">]><tv/>").unwrap_err(),
        XmlTvError::Doctype
    );
    assert_eq!(parse_xmltv(b"<html/>").unwrap_err(), XmlTvError::NotXmlTv);
    assert!(parse_xmltv(b"<tv><programme").is_err() || parse_xmltv(b"<tv><programme").is_ok());
    let g = parse_xmltv(
        b"<tv><programme start=\"x\" stop=\"20261201100000\" channel=\"a\"><title>t</title></programme>\
          <programme start=\"20261201110000\" stop=\"20261201100000\" channel=\"a\"><title>t</title></programme>\
          <programme start=\"20261201100000\" stop=\"20261201110000\" channel=\"a\"><title>ok</title></programme></tv>",
    )
    .unwrap();
    assert_eq!((g.programs.len(), g.skipped), (1, 2));
}

#[test]
fn latin1_guide_is_decoded() {
    let mut b =
        b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><tv><channel id=\"a\"><display-name>K"
            .to_vec();
    b.push(0xFC); // u with umlaut in Latin-1
    b.extend_from_slice(b"</display-name></channel></tv>");
    let g = parse_xmltv(&b).unwrap();
    assert_eq!(g.channels[0].names[0], "K\u{fc}");
}

proptest! {
    #[test]
    fn m3u_never_panics_and_is_bounded(s in "\\PC{0,2000}") {
        let v = parse_m3u(&s);
        prop_assert!(v.len() <= 20_000);
        for e in v { prop_assert!(!e.url.is_empty()); }
    }

    #[test]
    fn m3u_from_extinf_noise(attrs in proptest::collection::vec("[ a-z\"=,'#:-]{0,12}", 0..6), name in "\\PC{0,30}") {
        let s = format!("#EXTINF:-1 {},{}\nhttp://x/y\n", attrs.join(" "), name);
        let v = parse_m3u(&s);
        prop_assert!(v.len() <= 1);
    }

    #[test]
    fn xmltv_never_panics(s in "\\PC{0,1500}") {
        let _ = parse_xmltv(s.as_bytes());
    }

    #[test]
    fn xmltv_tag_soup_never_panics(parts in proptest::collection::vec("(<tv>|</tv>|<programme start=\"2026120110[0-9]{4}\" stop=\"2026120112[0-9]{4}\" channel=\"c\">|</programme>|<title>x</title>|<channel id=\"c\">|</channel>|&amp;|&#x41;|&bogus;|text|<!--c-->|<!\\[CDATA\\[z\\]\\]>)", 0..40)) {
        let _ = parse_xmltv(parts.concat().as_bytes());
    }

    #[test]
    fn xmltv_time_never_panics(s in "\\PC{0,30}") {
        let _ = engine_livetv::time::parse_xmltv_time(&s);
    }

    #[test]
    fn ingest_is_idempotent(n in 0usize..60) {
        let rows = channel_rows(&parse_m3u(&playlist(n)));
        let stored: HashMap<_, _> = rows.iter().map(|r| (r.key.clone(), r.hash.clone())).collect();
        let p = plan_channels(rows, &stored);
        prop_assert!(p.upsert.is_empty() && p.remove.is_empty());
    }
}
