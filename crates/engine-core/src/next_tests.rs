#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{Confidence, Id, ItemKind, ItemRow, Numbers, UserItemData};

use super::{NextMode, Walk};

/// "2x3", "1x1-2" (a double episode), "0x4" (a special), "0x2>1" (a special that airs after season 1).
pub(crate) fn ep((n, name): (usize, &&str)) -> ItemRow {
    let (place, after) = name.split_once('>').unwrap_or((name, ""));
    let (season, no) = place.split_once('x').unwrap();
    let (no, end) = no.split_once('-').unwrap_or((no, ""));
    ItemRow {
        id: Id::from_bytes([u8::try_from(n).unwrap(); 16]),
        library_id: Id::from_bytes([200; 16]),
        kind: ItemKind::Episode,
        parent_id: None,
        logical_key: (*name).into(),
        content_key: (*name).into(),
        title: (*name).into(),
        original_title: None,
        sort_title: (*name).into(),
        year: None,
        premiere_at: None,
        overview: None,
        tagline: None,
        runtime_ms: None,
        official_rating: None,
        community_rating: None,
        critic_rating: None,
        confidence: Confidence::Strict,
        locked_fields: vec![],
        numbers: Some(Numbers {
            season: season.parse().ok(),
            episode: no.parse().ok(),
            end_episode: end.parse().ok(),
            airs_after_season: after.parse().ok(),
            ..Numbers::default()
        }),
        provider_ids: vec![],
        added_at: 0,
        modified_at: 0,
        metadata_at: None,
        missing_since: None,
        files: vec![],
        rev: 0,
    }
}

/// `seen`: (episode, when, how often). `begun`: (episode, when).
fn walk(eps: &[&str], seen: &[(&str, i64, i32)], begun: &[(&str, i64)]) -> Walk {
    let user = Id::from_bytes([201; 16]);
    let mut data = Vec::new();
    for (name, at, times) in seen {
        let mut d = UserItemData::new(user, *name, *at);
        d.played = true;
        d.play_count = (*times).try_into().unwrap();
        d.last_played_at = Some(*at);
        data.push(d);
    }
    for (name, at) in begun {
        let mut d = UserItemData::new(user, *name, *at);
        d.position_ms = 60_000;
        d.last_played_at = Some(*at);
        data.push(d);
    }
    Walk::new(eps.iter().enumerate().rev().map(ep).collect(), data)
}

/// What the start page offers.
fn next(w: &Walk) -> Option<&str> {
    let (last, _) = w.last()?;
    w.after(last, w.seen_again(last)).map(|e| e.title.as_str())
}

fn target(w: &Walk) -> (&str, NextMode) {
    let (e, mode) = w.target(0).unwrap();
    (e.title.as_str(), mode)
}

const TWO: &[&str] = &["0x1", "0x2", "1x1", "1x2", "1x3", "2x1", "2x2"];

#[test]
fn the_one_after_the_episode_watched_last_not_the_first_gap() {
    let w = walk(TWO, &[("1x1", 10, 1), ("1x3", 20, 1)], &[]);
    assert_eq!(next(&w), Some("2x1"));
    // Watched last by date, not furthest on; what was seen is stepped over.
    let w = walk(TWO, &[("2x1", 10, 1), ("1x1", 20, 1)], &[]);
    assert_eq!(next(&w), Some("1x2"));
    let w = walk(TWO, &[("1x2", 10, 1), ("1x1", 20, 1)], &[]);
    assert_eq!(next(&w), Some("1x3"));
    let w = walk(TWO, &[("2x2", 10, 1)], &[]);
    assert_eq!(next(&w), None);
}

#[test]
fn an_old_episode_watched_again_is_followed_by_the_one_after_it() {
    let seen = [("1x1", 50, 2), ("1x2", 11, 1), ("1x3", 12, 1)];
    let w = walk(TWO, &seen, &[]);
    assert_eq!(next(&w), Some("1x2"));
    assert_eq!(target(&w), ("1x2", NextMode::Next));
}

#[test]
fn a_season_ticked_off_at_once_goes_on_with_the_next() {
    let seen = [("0x1", 9, 1), ("1x1", 9, 1), ("1x2", 9, 1), ("1x3", 9, 1)];
    assert_eq!(next(&walk(TWO, &seen, &[])), Some("2x1"));
}

#[test]
fn specials_stand_in_between_only_for_who_watches_them() {
    let eps = &["0x1", "0x2>1", "0x3", "1x1", "1x2", "2x1"];
    let w = walk(eps, &[("1x1", 10, 1), ("1x2", 20, 1)], &[]);
    assert_eq!(
        next(&w),
        Some("2x1"),
        "the special after season 1 is no part of the way"
    );
    // Somebody watches the specials: the next special, then on in the series.
    let w = walk(eps, &[("1x1", 10, 1), ("0x1", 20, 1)], &[]);
    assert_eq!(next(&w), Some("0x3"));
    let w = walk(eps, &[("1x1", 10, 1), ("0x1", 20, 1), ("0x3", 30, 1)], &[]);
    assert_eq!(next(&w), Some("1x2"));
    // One with a place in the series: on from that place.
    let w = walk(eps, &[("1x1", 10, 1), ("0x2>1", 20, 1)], &[]);
    assert_eq!(next(&w), Some("2x1"));
}

#[test]
fn the_second_half_of_a_double_episode_is_not_offered_again() {
    let eps = &["1x1-2", "1x2", "1x3"];
    assert_eq!(next(&walk(eps, &[("1x1-2", 10, 1)], &[])), Some("1x3"));
}

#[test]
fn play_on_a_series() {
    assert_eq!(target(&walk(TWO, &[], &[])), ("1x1", NextMode::Start));
    let w = walk(TWO, &[("1x1", 10, 1)], &[("1x2", 20)]);
    assert_eq!(target(&w), ("1x2", NextMode::Resume));
    // Begun and left, then another one watched to its end: on from that one.
    let w = walk(TWO, &[("1x3", 30, 1)], &[("1x2", 20)]);
    assert_eq!(target(&w), ("2x1", NextMode::Next));
    // Everything watched: from the beginning.
    let w = walk(&["1x1", "1x2"], &[("1x1", 1, 1), ("1x2", 2, 1)], &[]);
    assert_eq!(target(&w), ("1x1", NextMode::Start));
    // Only specials.
    assert_eq!(target(&walk(&["0x1"], &[], &[])), ("0x1", NextMode::Start));
    assert!(walk(&[], &[], &[]).target(0).is_none());
}

#[test]
fn a_file_without_a_number_is_never_next() {
    let eps = &["1x", "1x1", "1x2", "2x1", "0x"];
    assert_eq!(target(&walk(eps, &[], &[])), ("1x1", NextMode::Start));
    assert_eq!(next(&walk(eps, &[("1x2", 10, 1)], &[])), Some("2x1"));
    // Watched last or begun last, it does not lead anywhere: the series goes on where it was.
    let w = walk(eps, &[("1x1", 10, 1), ("1x", 20, 1)], &[("0x", 30)]);
    assert_eq!(next(&w), Some("1x2"));
    assert_eq!(target(&w), ("1x2", NextMode::Next));
    assert!(walk(eps, &[("2x1", 10, 1)], &[]).last().is_some());
    assert_eq!(next(&walk(eps, &[("2x1", 10, 1)], &[])), None);
    // A series that has only such files can still be started.
    assert_eq!(target(&walk(&["1x"], &[], &[])), ("1x", NextMode::Start));
}
