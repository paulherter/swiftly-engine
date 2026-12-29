//! A tuner or guide that gets another name and address stays the same row, with its channels.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::{EngineError, Id};
use engine_livetv::hdhomerun::{add_tuner, parse_address, source_of};
use engine_livetv::{ChannelRow, GuideSource, LiveTvStore};

#[test]
fn a_changed_tuner_keeps_its_channels_and_its_old_address_is_free_again() {
    let s = Store::new();
    let (a, b) = (
        parse_address("192.0.2.1").unwrap(),
        parse_address("192.0.2.2").unwrap(),
    );
    let (mut t, made) = add_tuner(&s, "Eins", &a).unwrap();
    assert!(made);
    let row = ChannelRow {
        key: "k".into(),
        number: None,
        name: "K".into(),
        logo: None,
        group: None,
        url: "http://192.0.2.1:5004/auto/v1".into(),
        xmltv_id: None,
        hash: "h".into(),
    };
    s.apply_channels(t.id, vec![row], vec![]).unwrap();
    let channel = s.channels().unwrap()[0].id;

    t.name = "Zwei".into();
    t.source = source_of(&b);
    s.change_tuner(t.clone()).unwrap();
    let now = s.tuner(t.id).unwrap().unwrap();
    assert_eq!((now.name.as_str(), now.source), ("Zwei", source_of(&b)));
    assert_eq!(now.channel_count, 1);
    assert_eq!(s.channels().unwrap()[0].id, channel);

    // The id of a device comes from its address: another one at the old address is another tuner.
    let (other, made) = add_tuner(&s, "Drei", &a).unwrap();
    assert!(made);
    assert_ne!(other.id, t.id);
    let (again, made) = add_tuner(&s, "Drei", &a).unwrap();
    assert_eq!((again.id, made), (other.id, false));

    t.id = Id::from_bytes([9; 16]);
    assert!(matches!(s.change_tuner(t), Err(EngineError::NotFound)));
}

#[test]
fn a_changed_guide_keeps_its_place_in_the_chain() {
    let s = Store::new();
    let guide = |n: u8, fallback_of: Option<Id>| GuideSource {
        id: Id::from_bytes([n; 16]),
        name: format!("G{n}"),
        source: format!("/config/{n}.xml"),
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        program_count: 0,
        preset: None,
        fallback_of,
        position: i64::from(n),
        min_channels: 3,
    };
    let first = guide(1, None);
    let mut second = guide(2, Some(first.id));
    s.add_guide(first.clone()).unwrap();
    s.add_guide(second.clone()).unwrap();
    second.name = "Neu".into();
    second.source = "/config/neu.xml".into();
    s.change_guide(second.clone()).unwrap();
    let now = s.guide(second.id).unwrap().unwrap();
    assert_eq!(
        (now.name, now.source),
        (second.name.clone(), second.source.clone())
    );
    assert_eq!(
        (now.fallback_of, now.position, now.min_channels),
        (Some(first.id), 2, 3)
    );
    second.id = Id::from_bytes([9; 16]);
    assert!(matches!(s.change_guide(second), Err(EngineError::NotFound)));
}
