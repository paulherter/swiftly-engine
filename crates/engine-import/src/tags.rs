//! Tags of the old server, compared and inherited the way it does it.
//!
//! Jellyfin compares tags without accents and case in its lists (10.7 and later) and since 12 also
//! without punctuation, so a blocked "fur" hides "für". The engine only ignores the case. Every other
//! spelling that is in use there therefore becomes a blocked tag of its own. An allowed tag is not
//! widened: that way somebody sees less, not more.
//!
//! A tag on a library, a folder or an album counts for everything in it.

use std::collections::BTreeSet;

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::source::{SrcDb, SrcExcluded};

/// Case, accents and punctuation gone, blanks collapsed.
fn plain(tag: &str) -> String {
    let mut out = String::new();
    for c in tag.nfkd().filter(|c| !is_combining_mark(*c)) {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ø' | 'Ø' => out.push('o'),
            'ł' | 'Ł' => out.push('l'),
            'đ' | 'Đ' => out.push('d'),
            'ı' => out.push('i'),
            'æ' | 'Æ' => out.push_str("ae"),
            'œ' | 'Œ' => out.push_str("oe"),
            c if c.is_alphanumeric() => out.extend(c.to_lowercase()),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn lower(tag: &str) -> String {
    tag.trim().to_lowercase()
}

fn same(a: &str, b: &str) -> bool {
    let (x, y) = (plain(a), plain(b));
    lower(a) == lower(b) || !x.is_empty() && x == y
}

/// Gives everybody the spellings that are in use of the tags they are kept from, and closes the
/// libraries and folders that carry one.
pub(crate) fn settle(db: &mut SrcDb) {
    if db.users.iter().all(|u| u.rights.blocked_tags.is_empty()) {
        return;
    }
    let marks = db.marks.values().chain(db.files.iter().map(|f| &f.mark));
    let marks = marks.chain(db.collections.iter().map(|c| &c.mark));
    let used: BTreeSet<&String> = marks
        .flat_map(|m| &m.tags)
        .chain(db.folder_tags.iter().flat_map(|f| &f.tags))
        .collect();
    for u in &mut db.users {
        let blocked = u.rights.blocked_tags.clone();
        for t in &used {
            let known = blocked.iter().any(|b| lower(b) == lower(t));
            if !known && blocked.iter().any(|b| same(b, t)) {
                u.rights.blocked_tags.push((*t).clone());
            }
        }
        for f in &db.folder_tags {
            if f.album || !f.tags.iter().any(|t| blocked.iter().any(|b| same(b, t))) {
                continue;
            }
            match (f.library, &f.path) {
                (Some(l), None) => u.rights.closed.push(l),
                (library, path) => u.rights.excluded.push(SrcExcluded {
                    library,
                    path: path.clone(),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::same;

    #[test]
    fn spellings_of_one_tag() {
        for (a, b, is) in [
            ("für", "FUR", true),
            ("Sci-Fi: böse!", "sci fi  bose", true),
            ("Straße", "strasse", true),
            ("ab 18", "ab 16", false),
            ("!!!", "???", false),
            ("!!!", "!!!", true),
        ] {
            assert_eq!(same(a, b), is, "{a} {b}");
        }
    }
}
