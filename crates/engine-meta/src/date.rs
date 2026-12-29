//! Strict dates: `YYYY-MM-DD` (a time after it is ignored). Anything else gives `None`, so one odd
//! date in a provider answer never drops the whole item.

const fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Unix milliseconds of 00:00 UTC of the day.
pub fn parse_date_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let head = s.get(..10)?;
    if let Some(rest) = s.get(10..)
        && !(rest.is_empty() || rest.starts_with('T') || rest.starts_with(' '))
    {
        return None;
    }
    let b = head.as_bytes();
    if b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = head.get(r)?;
        if t.bytes().all(|c| c.is_ascii_digit()) {
            t.parse().ok()
        } else {
            None
        }
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap(y) {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=dim).contains(&d) || y < 1800 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400_000)
}

/// The year of a `YYYY...` text.
pub fn parse_year(s: &str) -> Option<i32> {
    let y: i32 = s.trim().get(..4)?.parse().ok()?;
    (1800..=2200).contains(&y).then_some(y)
}

/// Epoch milliseconds (UTC) as `YYYY-MM-DD`; the inverse of [`parse_date_ms`].
pub fn date_text(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod date_text_tests {
    use super::*;

    #[test]
    fn date_text_round_trips() {
        for d in ["2026-11-03", "2000-02-29", "1999-12-31", "1970-01-01"] {
            assert_eq!(date_text(parse_date_ms(d).unwrap()), d);
        }
    }
}
