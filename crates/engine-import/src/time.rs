//! Jellyfin's timestamps: `2026-08-11 14:12:30.8763911` (UTC, EF Core), also `T` and a trailing `Z`.

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix milliseconds, or `None` for anything that is not a plausible date.
pub fn parse_ms(text: &str) -> Option<i64> {
    let t = text.trim().trim_end_matches('Z');
    let (date, time) = t.split_once([' ', 'T'])?;
    let mut d = date.split('-');
    let (y, m, day) = (
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
    );
    if d.next().is_some()
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&day)
        || !(1900..=2200).contains(&y)
    {
        return None;
    }
    // A UTC offset (`+02:00`) is not written by Jellyfin; refuse it rather than guess.
    if time.contains(['+', '-']) {
        return None;
    }
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut p = hms.split(':');
    let (h, mi, s) = (
        p.next()?.parse::<i64>().ok()?,
        p.next()?.parse::<i64>().ok()?,
        p.next().unwrap_or("0").parse::<i64>().ok()?,
    );
    if p.next().is_some()
        || !(0..24).contains(&h)
        || !(0..60).contains(&mi)
        || !(0..61).contains(&s)
    {
        return None;
    }
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take(3).collect();
        let padded = format!("{digits:0<3}");
        padded.parse().ok()?
    };
    Some(((days_from_civil(y, m, day) * 24 + h) * 60 + mi) * 60_000 + s * 1000 + ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ef_core_and_iso_forms() {
        assert_eq!(parse_ms("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_ms("1970-01-02T00:00:01.5Z"), Some(86_401_500));
        // 2026-08-11 14:12:30.876 UTC
        assert_eq!(
            parse_ms("2026-08-11 14:12:30.8763911"),
            Some(1_786_457_550_876)
        );
        assert_eq!(parse_ms("2000-03-01 00:00:00"), Some(951_868_800_000));
    }

    #[test]
    fn junk_is_none() {
        for t in [
            "",
            "x",
            "2026-13-01 00:00:00",
            "2026-08-11",
            "2026-08-11 25:00:00",
            "2026-08-11 10:00:00+02:00",
        ] {
            assert_eq!(parse_ms(t), None, "{t}");
        }
    }
}
