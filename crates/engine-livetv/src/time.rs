//! XMLTV time stamps (`20261201183000 +0100`) as Unix milliseconds.

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYYMMDD[HH[MM[SS]]] [+-HHMM|Z]`; no zone = UTC. `None` for anything else.
pub fn parse_xmltv_time(text: &str) -> Option<i64> {
    let t = text.trim();
    let (stamp, zone) = match t.find([' ', '+', '-', 'Z']) {
        Some(i) => (&t[..i], t[i..].trim()),
        None => (t, ""),
    };
    if stamp.len() < 8 || stamp.len() > 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> {
        if a >= stamp.len() {
            return Some(0);
        }
        stamp.get(a..b.min(stamp.len()))?.parse().ok()
    };
    let (y, mo, d) = (num(0, 4)?, num(4, 6)?, num(6, 8)?);
    let (h, mi, s) = (num(8, 10)?, num(10, 12)?, num(12, 14)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let offset = if zone.is_empty() || zone == "Z" {
        0
    } else {
        let sign = match zone.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let digits = &zone[1..];
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (oh, om): (i64, i64) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
        if oh > 14 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    };
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s - offset;
    Some(secs * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_and_short_forms() {
        assert_eq!(parse_xmltv_time("19700101000000 +0000"), Some(0));
        assert_eq!(
            parse_xmltv_time("20261201183000 +0100"),
            parse_xmltv_time("20261201173000")
        );
        assert_eq!(
            parse_xmltv_time("20261201"),
            parse_xmltv_time("20261201000000 Z")
        );
        assert_eq!(parse_xmltv_time("20000301000000"), Some(951_868_800_000));
        assert_eq!(parse_xmltv_time("2026-12-01"), None);
        assert_eq!(parse_xmltv_time("20261301000000"), None);
        assert_eq!(parse_xmltv_time("20261201000000 +9999"), None);
    }
}
