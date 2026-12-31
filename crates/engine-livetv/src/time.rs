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

/// The zone names guides write, as hours from UTC (summer time has a name of its own).
fn named_zone(name: &str) -> Option<i64> {
    Some(match name.to_ascii_uppercase().as_str() {
        "" | "Z" | "UTC" | "GMT" | "WET" => 0,
        "CET" | "MET" | "BST" | "WEST" => 1,
        "CEST" | "MEST" | "EET" => 2,
        "EEST" | "MSK" => 3,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => return None,
    })
}

/// `YYYYMMDD[HH[MM[SS]]]` with `+-HH`, `+-HHMM`, `+-HH:MM` or the name of a zone; no zone = UTC.
/// `None` for anything else.
pub fn parse_xmltv_time(text: &str) -> Option<i64> {
    let t = text.trim();
    let (stamp, zone) = match t.find(|c: char| !c.is_ascii_digit()) {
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
    let offset = match zone.as_bytes().first() {
        Some(sign @ (b'+' | b'-')) => {
            let (oh, om) = match &zone[1..] {
                z if z.len() == 5 => z.split_once(':')?,
                z if z.is_ascii() && z.len() == 4 => z.split_at(2),
                z => (z, "00"),
            };
            let two = |v: &str| -> Option<i64> {
                (v.len() == 2 && v.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| v.parse().ok())
                    .flatten()
            };
            let (oh, om) = (two(oh)?, two(om)?);
            if oh > 14 || om > 59 {
                return None;
            }
            (oh * 3600 + om * 60) * if *sign == b'+' { 1 } else { -1 }
        }
        _ => named_zone(zone)? * 3600,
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

    #[test]
    fn zones_by_name_and_with_a_colon() {
        let ten = parse_xmltv_time("20261201100000");
        assert!(ten.is_some());
        for same in [
            "20261201100000 UTC",
            "20261201100000 gmt",
            "20261201110000 CET",
            "20261201110000CET",
            "20261201120000 CEST",
            "20261201110000 +01:00",
            "20261201110000 +01",
            "20261201050000 EST",
        ] {
            assert_eq!(parse_xmltv_time(same), ten, "{same}");
        }
        assert_eq!(parse_xmltv_time("20261201100000 Mars"), None);
        assert_eq!(parse_xmltv_time("20261201100000 +1:0"), None);
    }
}
