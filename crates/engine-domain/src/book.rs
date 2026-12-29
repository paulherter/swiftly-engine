//! What a book or audiobook has beyond the item row (ARCHITECTURE.md 11.3): the fields live in
//! the side table `book_meta`, one row per item.

use serde::{Deserialize, Serialize};

/// Author, narrator, series and the two book ids of one item. `None` = not known; a write with a
/// `None` field leaves the stored value alone, so the scanner and the metadata job can both fill
/// the same row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BookMeta {
    pub author: Option<String>,
    pub narrator: Option<String>,
    pub series: Option<String>,
    /// Position in the series (`2`, `2.5`).
    pub series_no: Option<f64>,
    /// ISBN-13, digits only.
    pub isbn: Option<String>,
    /// Audible id (`B0` and eight letters or digits).
    pub asin: Option<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
}

impl BookMeta {
    /// True when no field is set.
    pub fn is_empty(&self) -> bool {
        *self == BookMeta::default()
    }

    /// Fills every field that is `None` here from `other`.
    pub fn fill_from(&mut self, other: &BookMeta) {
        macro_rules! f {
            ($($n:ident),+) => {$( if self.$n.is_none() { self.$n = other.$n.clone(); } )+};
        }
        f!(
            author, narrator, series, series_no, isbn, asin, language, publisher
        );
    }
}

/// Digits of an ISBN-10 or ISBN-13 as an ISBN-13, or `None` when it is neither or the check
/// digit is wrong. An ISBN-10 is converted (`978` + first nine digits + new check digit).
pub fn normalize_isbn(text: &str) -> Option<String> {
    let s: String = text
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
        .collect();
    let digits = |s: &str| -> Option<Vec<u32>> {
        s.chars()
            .map(|c| match c {
                'X' | 'x' => Some(10),
                c => c.to_digit(10),
            })
            .collect()
    };
    let check13 = |d: &[u32]| -> u32 {
        let sum: u32 = d
            .iter()
            .take(12)
            .enumerate()
            .map(|(i, v)| if i % 2 == 0 { *v } else { v * 3 })
            .sum();
        (10 - sum % 10) % 10
    };
    match s.len() {
        13 => {
            let d = digits(&s)?;
            if d.contains(&10)
                || check13(&d) != d[12]
                || !(s.starts_with("978") || s.starts_with("979"))
            {
                return None;
            }
            Some(s)
        }
        10 => {
            let d = digits(&s)?;
            if d[..9].contains(&10) {
                return None;
            }
            let sum: u32 = d.iter().enumerate().map(|(i, v)| v * (10 - i as u32)).sum();
            if !sum.is_multiple_of(11) {
                return None;
            }
            let mut d13 = vec![9, 7, 8];
            d13.extend_from_slice(&d[..9]);
            let c = check13(&d13);
            Some(format!("978{}{c}", &s[..9]))
        }
        _ => None,
    }
}

/// An Audible id: ten characters, `B0` first, then letters or digits (upper-cased).
pub fn normalize_asin(text: &str) -> Option<String> {
    let t = text.trim().to_ascii_uppercase();
    (t.len() == 10 && t.starts_with("B0") && t.chars().all(|c| c.is_ascii_alphanumeric()))
        .then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isbn_forms_meet_in_one() {
        assert_eq!(
            normalize_isbn("978-0-261-10235-4").as_deref(),
            Some("9780261102354")
        );
        assert_eq!(
            normalize_isbn("0-261-10235-4").as_deref(),
            Some("9780261102354")
        );
        assert_eq!(normalize_isbn("9780261102355"), None, "bad check digit");
        assert_eq!(normalize_isbn("12345"), None);
        assert_eq!(
            normalize_isbn("080442957X").as_deref(),
            Some("9780804429573")
        );
    }

    #[test]
    fn asin_shape() {
        assert_eq!(normalize_asin("b08g9prs1k").as_deref(), Some("B08G9PRS1K"));
        assert_eq!(normalize_asin("A08G9PRS1K"), None);
        assert_eq!(normalize_asin("B08G9PRS1"), None);
    }
}
