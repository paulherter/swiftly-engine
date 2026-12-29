//! LIVE-4: the built-in list of the German public broadcasters is sound: both files agree, every
//! stream is on a broadcaster's own host, nothing from a third-party restream host.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use engine_livetv::m3u::parse_m3u;
use engine_livetv::preset::{self, OEFFIS};

/// Hosts the broadcasters themselves publish their streams on (their CDNs).
const OWN_HOST_SUFFIXES: &[&str] = &["ard-mcdn.de", "akamaized.net", "mcdn.br.de", "mcdn.ndr.de"];

#[test]
fn the_public_broadcaster_preset_is_embedded_and_parses() {
    let p = preset::get(OEFFIS).expect("preset");
    assert_eq!(p.channels.len(), 19);
    assert_eq!(parse_m3u(p.m3u).len(), 19);
    assert!(!p.guides.is_empty());
    assert!(preset::get("nope").is_none());
    assert_eq!(
        preset::id_of_source(&preset::source_of(OEFFIS)),
        Some(OEFFIS)
    );
    assert_eq!(preset::id_of_source("https://x/y.m3u"), None);
}

#[test]
fn playlist_and_facts_agree_and_a_mismatch_is_caught() {
    let m3u = include_str!("../../presets/oeffentlich-rechtlich.m3u");
    let toml = include_str!("../../presets/oeffentlich-rechtlich.toml");
    preset::consistency(m3u, toml).unwrap();
    let broken = m3u.replacen("Das Erste\nhttps", "Das Erste\nhttps://other.example/", 1);
    assert!(preset::consistency(&broken, toml).is_err());
}

#[test]
fn every_stream_is_https_on_a_broadcaster_host_and_unique() {
    let p = preset::get(OEFFIS).unwrap();
    let mut seen = HashSet::new();
    for c in &p.channels {
        assert!(seen.insert(c.url.clone()), "twice: {}", c.url);
        let u = c.url.strip_prefix("https://").expect("https");
        let host = u.split('/').next().unwrap();
        assert!(
            OWN_HOST_SUFFIXES.iter().any(|s| host.ends_with(s)),
            "not a broadcaster host: {host}"
        );
        assert!(c.page.starts_with("https://"));
        assert_eq!(c.checked.len(), 10);
        assert!(!c.name.is_empty());
    }
    for bad in ["antik.sk", "cdn-redge", "freem3u"] {
        assert!(!p.m3u.contains(bad));
    }
}

#[test]
fn known_germany_only_channels_are_flagged_and_free_ones_are_not() {
    let p = preset::get(OEFFIS).unwrap();
    let geo = |n: &str| p.channels.iter().find(|c| c.name == n).unwrap().geo_de;
    for n in ["ZDF", "ZDFneo", "3sat", "arte", "phoenix", "rbb Fernsehen"] {
        assert!(geo(n), "{n}");
    }
    for n in ["Das Erste", "KiKA", "tagesschau24", "WDR Fernsehen"] {
        assert!(!geo(n), "{n}");
    }
}

#[test]
fn the_guide_list_has_no_scraping_source() {
    let p = preset::get(OEFFIS).unwrap();
    for g in &p.guides {
        assert!(g.url.starts_with("https://"));
        assert!(g.url.contains(".xml"), "a plain XMLTV file: {}", g.url);
        assert!(g.min_channels >= 1);
    }
}
