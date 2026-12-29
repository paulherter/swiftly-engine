//! Parental scores of the old servers. Jellyfin counts in ages since 10.9. Emby and Jellyfin up to
//! 10.8 have a scale of their own from 1 to 10, where a limit of 7 means PG-13. The numbers were
//! read from real servers (`tests/fixtures/lab_ratings.json`).
//!
//! A limit becomes the highest age all of whose ratings were allowed there; where the two scales do
//! not fit, the younger age counts.

use engine_domain::rating_age;

use crate::source::{SrcDb, SrcMark};

/// An Emby limit as a rating the engine reads (4.8 and 4.10).
pub(crate) fn emby_limit(score: i64) -> &'static str {
    match score {
        ..=1 => "G",
        // TV-Y7 is 3, but FSK 6 is 5 already.
        2..=4 => "FSK 5",
        5..=6 => "PG",
        7 => "PG-13",
        // TV-14 and GB-15; FSK 16 and R are 9.
        8 => "FSK 15",
        9 => "R",
        _ => "NC-17",
    }
}

/// The same for Jellyfin up to 10.8. There FSK 16 is 8 and FSK 18 is 9.
pub(crate) fn old_jellyfin_limit(score: i64) -> &'static str {
    match score {
        8 => "FSK 16",
        n => emby_limit(n),
    }
}

/// `10.8.13` and older.
pub(crate) fn is_old_jellyfin(version: &str) -> bool {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    matches!((parts.next(), parts.next()), (Some(Some(10)), Some(Some(n))) if n < 9)
}

/// Texts the engine can not read that really have a 0 since 10.9 (`lab_ratings.json`).
const REAL_ZEROS: [&str; 2] = ["Educational", "Infoprogramm"];

/// What the titles say about the numbers beside them.
#[derive(Default)]
struct Scale {
    /// Some title has a number that only the old scale, only the new one gives it.
    old: bool,
    ages: bool,
    /// A rating that is not "from 0" has a 0: the server stored what it could not read as 0.
    false_zeros: bool,
}

/// Gives everybody with a limit on the old scale the rating it stands for.
pub(crate) fn use_old_scale(db: &mut SrcDb) {
    for u in &mut db.users {
        u.rating_label = u.max_rating.map(|n| old_jellyfin_limit(n).to_owned());
    }
}

/// A database does not name its scale, but its titles carry rating and score side by side. Without
/// a title that tells, the limit is read as an age: that is never the wider one.
pub(crate) fn settle(db: &mut SrcDb) {
    if is_old(db) {
        use_old_scale(db);
    }
}

fn is_old(db: &SrcDb) -> bool {
    let s = scale_of(db);
    s.old && !s.ages
}

/// Only a rating the engine can read says something: nobody knows what an unknown one is worth.
fn scale_of(db: &SrcDb) -> Scale {
    let mut out = Scale::default();
    let mut look = |m: &SrcMark| {
        let (Some(text), Some(score)) = (m.rating.as_deref(), m.score) else {
            return;
        };
        let age = rating_age(text).unwrap_or(0);
        out.false_zeros |= age > 0 && score == 0;
        out.old |= age >= 12 && (1..=10).contains(&score);
        out.ages |= age >= 12 && score > 10;
    };
    db.marks.values().for_each(&mut look);
    db.files.iter().for_each(|f| look(&f.mark));
    out
}

/// Up to 10.8 a rating the server could not read is stored as 0 ("FSK 6" beside a German table that
/// only knows "FSK-6"), and such a title was unrated. From 10.9 on that is empty, and 0 is the score of
/// "FSK 0". Both may be in the files of 10.7 to 10.10, so a 0 only counts beside such a text, and only
/// while nothing says that this server stored the others like that. In doubt a title is unrated: that
/// never shows more.
pub(crate) fn drop_false_zeros(db: &mut SrcDb) {
    let s = scale_of(db);
    let zeros = s.ages || !s.old && !s.false_zeros;
    let own = db.marks.values_mut();
    let own = own.chain(db.files.iter_mut().map(|f| &mut f.mark));
    for m in own.chain(db.collections.iter_mut().map(|c| &mut c.mark)) {
        let text = m.rating.as_deref().unwrap_or_default();
        let real = match rating_age(text) {
            Some(age) => age == 0 && zeros,
            None => s.ages && REAL_ZEROS.contains(&text.trim()),
        };
        if m.score == Some(0) && !real {
            (m.score, m.sub) = (None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SrcUser;
    use engine_domain::Id;
    use serde_json::Value;

    /// Every limit and every rating the lab servers list: what the engine would let through at the
    /// limit's new rating was let through there.
    #[test]
    fn no_limit_of_a_real_server_gets_wider() {
        let lab: Value =
            serde_json::from_str(include_str!("../tests/fixtures/lab_ratings.json")).unwrap();
        for (server, said) in lab.as_object().unwrap() {
            for limit in 1..=18i64 {
                let old = said["version"].as_str().is_some_and(is_old_jellyfin);
                let label = if server.starts_with("emby") {
                    emby_limit(limit).to_owned()
                } else if old {
                    old_jellyfin_limit(limit).to_owned()
                } else {
                    format!("FSK {limit}")
                };
                let max = rating_age(&label).unwrap();
                let seen = &said["sees"][limit.to_string()];
                let seen: Vec<&str> = seen
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                for (rating, score) in said["scores"].as_object().unwrap() {
                    let Some(age) = rating_age(rating) else {
                        continue;
                    };
                    // Above 18 the engine makes no difference any more.
                    // "M" is 15 in Australia and for the engine, but the American R here.
                    if age == 18 && max == 18 || rating == "M" {
                        continue;
                    }
                    let there = score.as_i64().unwrap() <= limit;
                    assert!(there || age > max, "{server} {limit}: {rating} as {label}");
                }
                for rating in ["DE-0", "DE-6", "DE-12", "DE-16", "DE-18"] {
                    let age = rating_age(rating).unwrap();
                    let there = seen.contains(&rating);
                    assert!(there || age > max, "{server} {limit}: {rating} as {label}");
                    // And a German limit loses no German title.
                    let german = matches!(
                        (limit, old || server.starts_with("emby")),
                        (5 | 7, true) | (_, false)
                    );
                    assert!(
                        !german || !there || age <= max,
                        "{server} {limit}: {rating}"
                    );
                }
            }
        }
    }

    fn db(titles: &[(&str, i64)], limit: i64) -> SrcDb {
        let mut db = SrcDb::default();
        for (n, (text, score)) in (1..).zip(titles) {
            let mark = SrcMark {
                rating: Some((*text).to_owned()),
                score: Some(*score),
                ..SrcMark::default()
            };
            db.marks.insert(Id::from_bytes([n; 16]), mark);
        }
        db.users = vec![SrcUser {
            id: Id::default(),
            name: "kid".into(),
            password: None,
            max_rating: Some(limit),
            rating_label: None,
            block_unrated: vec![],
            unrated_by_list: true,
            remote_bitrate_limit: None,
            perms: Default::default(),
            folders: vec![],
            blocked_folders: vec![],
            has_avatar: false,
            avatar_path: None,
            rights: Default::default(),
        }];
        db
    }

    /// The database copy of a new server with a single title the engine can not read: the limit of 12
    /// stays an age. No rating of a real server says the wrong scale either.
    #[test]
    fn a_rating_nobody_can_read_says_nothing_about_the_scale() {
        for text in ["Infoprogramm", "Educational", "Quatsch"] {
            let mut one = db(&[(text, 0)], 12);
            settle(&mut one);
            assert_eq!(one.users[0].rating_label, None, "{text}");
        }
        let lab: Value =
            serde_json::from_str(include_str!("../tests/fixtures/lab_ratings.json")).unwrap();
        for (server, said) in lab.as_object().unwrap() {
            if server.starts_with("emby") {
                continue;
            }
            let old = said["version"].as_str().is_some_and(is_old_jellyfin);
            for (text, score) in said["scores"].as_object().unwrap() {
                let mut one = db(&[(text, score.as_i64().unwrap())], 7);
                settle(&mut one);
                let read_as_old = one.users[0].rating_label.is_some();
                assert!(!read_as_old || old, "{server}: {text} {score}");
            }
        }
    }

    /// 10.9 and later really give "Infoprogramm" a 0. Beside a title that proves the scale it stays.
    #[test]
    fn a_zero_that_is_one_stays() {
        let score = |titles: &[(&str, i64)]| {
            let mut db = db(titles, 12);
            drop_false_zeros(&mut db);
            db.marks[&Id::from_bytes([1; 16])].score
        };
        assert_eq!(score(&[("Infoprogramm", 0), ("FSK 16", 16)]), Some(0));
        assert_eq!(score(&[("Infoprogramm", 0), ("DE-16", 8)]), None);
        // Nobody can say it: then it counts as unrated, which never shows more.
        assert_eq!(score(&[("Infoprogramm", 0)]), None);
        assert_eq!(score(&[("Quatsch", 0), ("FSK 16", 16)]), None);
        // This one could not read "FSK 6", so its other zeros say nothing either.
        assert_eq!(score(&[("FSK 0", 0), ("FSK 6", 0)]), None);
        assert_eq!(score(&[("FSK 0", 0), ("DE-6", 6)]), Some(0));
    }

    #[test]
    fn versions_and_rows_tell_the_scale() {
        for (v, old) in [
            ("10.7.7", true),
            ("10.8.13", true),
            ("10.9.0", false),
            ("12.4", false),
            ("", false),
        ] {
            assert_eq!(is_old_jellyfin(v), old, "{v}");
        }
    }
}
