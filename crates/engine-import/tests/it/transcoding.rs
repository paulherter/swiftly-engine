#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Video conversion is off by default, except for somebody who moves from a Jellyfin that had it
//! on. The import reads Jellyfin's encoding settings
//! (`encoding.xml` beside a database copy or in the data folder's `config`, or the API) and turns the
//! engine's switch on, never off. The preview says so.
use crate::common;

use common::fake_server::{Data, Fake, Mode, start};
use common::*;
use engine_import::{Flavor, HttpReader, Options, Report, run, run_source};
use serde_json::json;

const TOKEN: &str = "s3cret-admin-key";
const VAAPI: &str = "<?xml version=\"1.0\"?><EncodingOptions><HardwareAccelerationType>vaapi</HardwareAccelerationType></EncodingOptions>";
const NONE: &str = "<?xml version=\"1.0\"?><EncodingOptions><HardwareAccelerationType>none</HardwareAccelerationType></EncodingOptions>";

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

fn switch(w: &World) -> Option<bool> {
    w.store
        .db()
        .read_blocking(|c| engine_db::repo::misc::setting_get(c, "transcoding.enabled"))
        .unwrap()
        .and_then(|v| v.as_bool())
}

fn import(w: &World, db: &std::path::Path, dry: bool) -> Report {
    run(&w.store, db, &opts(dry)).unwrap()
}

#[test]
fn a_database_copy_with_hardware_acceleration_turns_conversion_on() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    std::fs::write(dir.path().join("encoding.xml"), VAAPI).unwrap();
    assert_eq!(switch(&w), None, "off by default");

    // The preview says it and changes nothing.
    let preview = import(&w, &jf.path, true);
    assert!(preview.transcoding.read && preview.transcoding.on_in_source);
    assert_eq!(preview.transcoding.hardware.as_deref(), Some("vaapi"));
    assert!(preview.transcoding.turn_on);
    assert!(!preview.is_noop());
    assert_eq!(switch(&w), None);

    // The real run switches it on; the next run has nothing left to do for it.
    assert!(import(&w, &jf.path, false).transcoding.turn_on);
    assert_eq!(switch(&w), Some(true));
    let again = import(&w, &jf.path, false);
    assert!(again.transcoding.on_in_source && !again.transcoding.turn_on);
    assert!(again.is_noop());
}

#[test]
fn the_data_folders_config_folder_is_read_too() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    let jf = jellyfin(&dir.path().join("data"));
    std::fs::write(dir.path().join("config/encoding.xml"), VAAPI).unwrap();
    assert!(import(&w, &jf.path, false).transcoding.turn_on);
    assert_eq!(switch(&w), Some(true));
}

#[test]
fn without_a_file_conversion_stays_off_and_software_conversion_turns_it_on() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // No encoding.xml: nothing is known, nothing is shown, nothing changes.
    let w = world();
    let r = import(&w, &jf.path, false);
    assert_eq!(r.transcoding, Default::default());
    assert_eq!(switch(&w), None);
    // `none` is Jellyfin converting in software: read, shown as on, and switched on.
    std::fs::write(dir.path().join("encoding.xml"), NONE).unwrap();
    let w = world();
    let r = import(&w, &jf.path, false);
    assert!(r.transcoding.read && r.transcoding.on_in_source && r.transcoding.turn_on);
    assert_eq!(switch(&w), Some(true));
}

#[test]
fn a_source_that_converts_never_switches_an_engine_that_has_it_on_off_or_changes_it() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    std::fs::write(dir.path().join("encoding.xml"), NONE).unwrap();
    w.store
        .db()
        .write_blocking(|tx| {
            engine_db::repo::misc::setting_set(tx, "transcoding.enabled", &json!(true), 1)
        })
        .unwrap();
    import(&w, &jf.path, false);
    assert_eq!(switch(&w), Some(true), "an import never turns it off");
}

#[test]
fn the_api_way_reads_the_encoding_configuration() {
    let w = world();
    let server = start(Fake {
        data: Data {
            encoding: Some(json!({"hardwareAccelerationType": "nvenc"})),
            ..Data::default()
        },
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: TOKEN,
        cap: 50,
        hits: Default::default(),
    });
    let r = run_source(
        &w.store,
        &HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN),
        &opts(false),
        None,
    )
    .unwrap();
    assert_eq!(r.transcoding.hardware.as_deref(), Some("nvenc"));
    assert!(r.transcoding.turn_on);
    assert_eq!(switch(&w), Some(true));
}

#[test]
fn an_api_server_without_the_answer_changes_nothing() {
    let w = world();
    let server = start(Fake {
        data: Data::default(),
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: TOKEN,
        cap: 50,
        hits: Default::default(),
    });
    let r = run_source(
        &w.store,
        &HttpReader::new(Flavor::Jellyfin, &server.url, TOKEN),
        &opts(false),
        None,
    )
    .unwrap();
    assert_eq!(r.transcoding, Default::default());
    assert_eq!(switch(&w), None);
}
