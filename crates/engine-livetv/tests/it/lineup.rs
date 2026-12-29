//! LIVE-3: the line-up rules on stored channels: duplicates, groups, which entry plays.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;

use engine_domain::Id;
use engine_livetv::Channel;
use engine_livetv::lineup::{
    Health, ProgramKind, build, channel_health, group_counts, pick_source, program_kind,
    split_groups,
};

fn ch(n: u8, tuner: u8, name: &str, guide: Option<&str>, group: Option<&str>) -> Channel {
    Channel {
        id: Id::from_bytes([n; 16]),
        tuner: Id::from_bytes([100 + tuner; 16]),
        key: format!("k{n}"),
        number: None,
        name: name.to_owned(),
        logo: None,
        group: group.map(str::to_owned),
        url: format!("http://tv/{n}.ts"),
        guide_id: guide.map(str::to_owned),
        geo_de: false,
        health: engine_livetv::Health::Unknown,
        health_at: None,
    }
}

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

#[test]
fn same_guide_id_from_two_tuners_is_one_channel_with_an_alternate() {
    let l = build(vec![
        ch(1, 1, "Das Erste", Some("daserste.de"), None),
        ch(2, 1, "ZDF", Some("zdf.de"), None),
        ch(3, 2, "Das Erste HD", Some("DasErste.de"), None),
    ]);
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].id, id(1));
    assert_eq!(l[0].name, "Das Erste");
    assert_eq!(l[0].members.len(), 2);
    assert!(
        l[0].has_member(id(3)),
        "the alternate's id still finds the channel"
    );
    assert_eq!(l[1].members.len(), 1);
}

#[test]
fn a_repeated_guide_id_inside_one_playlist_is_a_backup_stream() {
    let l = build(vec![
        ch(1, 1, "arte", Some("arte.de"), None),
        ch(2, 1, "arte (Backup)", Some("arte.de"), None),
    ]);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].members.len(), 2);
}

#[test]
fn same_name_collapses_across_tuners_only() {
    let l = build(vec![
        ch(1, 1, "Kanal Eins", None, None),
        ch(2, 2, "kanal-eins", None, None),
        ch(3, 1, "Kanal   Eins", None, None),
    ]);
    // 1 and 2 meet (two tuners); 3 is a second channel of tuner 1 with that name and stays apart.
    assert_eq!(l.len(), 2, "{l:?}");
    assert_eq!(
        l[0].members.iter().map(|m| m.id).collect::<Vec<_>>(),
        [id(1), id(2)]
    );
    assert_eq!(l[1].id, id(3));
}

#[test]
fn a_name_match_joins_a_channel_that_has_a_guide_id() {
    let l = build(vec![
        ch(1, 1, "ZDF", Some("zdf.de"), None),
        ch(2, 2, "ZDF", None, None),
    ]);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].guide_id(), Some("zdf.de"));
}

#[test]
fn groups_split_on_semicolons_union_over_entries_and_dedupe_by_case() {
    assert_eq!(
        split_groups(" News ; Kids;;news ;"),
        vec!["News".to_owned(), "Kids".to_owned()]
    );
    let l = build(vec![
        ch(1, 1, "A", Some("a"), Some("News;Kinder")),
        ch(2, 2, "A", Some("a"), Some("kinder; Dokus")),
        ch(3, 1, "B", Some("b"), Some("Dokus")),
        ch(4, 1, "C", Some("c"), None),
    ]);
    assert_eq!(l[0].groups, ["News", "Kinder", "Dokus"]);
    assert!(l[0].in_group("DOKUS"));
    assert!(l[2].groups.is_empty());
    let counts = group_counts(&l);
    assert_eq!(
        counts,
        vec![
            ("Dokus".to_owned(), 2),
            ("Kinder".to_owned(), 1),
            ("News".to_owned(), 1)
        ]
    );
}

#[test]
fn number_comes_from_the_first_entry_that_has_one() {
    let mut a = ch(1, 1, "A", Some("a"), None);
    let mut b = ch(2, 2, "A", Some("a"), None);
    b.number = Some("7".into());
    a.number = None;
    let l = build(vec![a, b]);
    assert_eq!(l[0].number.as_deref(), Some("7"));
}

#[test]
fn the_entry_to_play_skips_dead_streams_and_prefers_the_asked_one() {
    let l = build(vec![
        ch(1, 1, "A", Some("a"), None),
        ch(2, 2, "A", Some("a"), None),
        ch(3, 3, "A", Some("a"), None),
    ]);
    let l = &l[0];
    let mut h: HashMap<Id, Health> = HashMap::new();
    assert_eq!(pick_source(l, &h, None).id, id(1));
    h.insert(id(1), Health::Dead);
    assert_eq!(
        pick_source(l, &h, None).id,
        id(2),
        "dead first entry is skipped"
    );
    h.insert(id(2), Health::Geo);
    assert_eq!(pick_source(l, &h, None).id, id(3), "fine beats geo");
    h.insert(id(3), Health::Dead);
    assert_eq!(pick_source(l, &h, None).id, id(2), "geo beats dead");
    assert_eq!(pick_source(l, &h, Some(id(2))).id, id(2));
    assert_eq!(
        pick_source(l, &h, Some(id(1))).id,
        id(2),
        "an asked dead one is not played"
    );
    h.insert(id(2), Health::Dead);
    assert_eq!(
        pick_source(l, &h, None).id,
        id(1),
        "all dead: try the first, it may be back"
    );
}

#[test]
fn channel_health_is_known_only_when_every_entry_is() {
    let l = build(vec![
        ch(1, 1, "A", Some("a"), None),
        ch(2, 2, "A", Some("a"), None),
    ]);
    let l = &l[0];
    let mut h = HashMap::new();
    assert_eq!(channel_health(l, &h), None);
    h.insert(id(1), Health::Dead);
    assert_eq!(channel_health(l, &h), None, "the second entry may work");
    h.insert(id(2), Health::Dead);
    assert_eq!(channel_health(l, &h), Some(Health::Dead));
    h.insert(id(2), Health::Geo);
    assert_eq!(channel_health(l, &h), Some(Health::Geo));
    assert_eq!(Health::parse("geo"), Some(Health::Geo));
    assert_eq!(Health::parse("x"), None);
    assert_eq!(Health::Dead.word(), "dead");
}

#[test]
fn programme_kinds_follow_the_categories() {
    let c = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(program_kind(&c(&["Spielfilm"]), false), ProgramKind::Movie);
    assert_eq!(program_kind(&c(&["Film"]), true), ProgramKind::Movie);
    assert_eq!(program_kind(&c(&["Nachrichten"]), false), ProgramKind::News);
    assert_eq!(program_kind(&c(&["Sport"]), false), ProgramKind::Sports);
    assert_eq!(program_kind(&c(&["Kinder"]), true), ProgramKind::Kids);
    assert_eq!(program_kind(&c(&[]), true), ProgramKind::Series);
    assert_eq!(program_kind(&c(&[]), false), ProgramKind::Other);
}
