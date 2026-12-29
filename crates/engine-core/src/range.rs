//! HTTP `Range` for direct play (SECURITY.md 2.19): at most one range; several ranges are
//! ignored (the whole file is served), an unsatisfiable range is 416.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeResult {
    /// No (usable) Range header: serve everything with 200.
    Full,
    /// Inclusive byte positions, 206.
    Partial { start: u64, end: u64 },
    /// 416 with `Content-Range: bytes */size`.
    Unsatisfiable,
}

pub fn parse_range(header: Option<&str>, size: u64) -> RangeResult {
    let Some(h) = header else {
        return RangeResult::Full;
    };
    let Some(spec) = h.trim().strip_prefix("bytes=") else {
        return RangeResult::Full;
    };
    if spec.contains(',') {
        return RangeResult::Full;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return RangeResult::Full;
    };
    let (a, b) = (a.trim(), b.trim());
    if size == 0 {
        return RangeResult::Unsatisfiable;
    }
    match (a.is_empty(), b.is_empty()) {
        (true, true) => RangeResult::Full,
        // Suffix: the last n bytes.
        (true, false) => match b.parse::<u64>() {
            Ok(0) => RangeResult::Unsatisfiable,
            Ok(n) => RangeResult::Partial {
                start: size.saturating_sub(n),
                end: size - 1,
            },
            Err(_) => RangeResult::Full,
        },
        (false, true) => match a.parse::<u64>() {
            Ok(s) if s < size => RangeResult::Partial {
                start: s,
                end: size - 1,
            },
            Ok(_) => RangeResult::Unsatisfiable,
            Err(_) => RangeResult::Full,
        },
        (false, false) => match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(s), Ok(e)) if s <= e => {
                if s >= size {
                    RangeResult::Unsatisfiable
                } else {
                    RangeResult::Partial {
                        start: s,
                        end: e.min(size - 1),
                    }
                }
            }
            (Ok(_), Ok(_)) => RangeResult::Full,
            _ => RangeResult::Full,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RangeResult::*;

    #[test]
    fn table() {
        let cases: &[(Option<&str>, u64, RangeResult)] = &[
            (None, 100, Full),
            (Some("bytes=0-9"), 100, Partial { start: 0, end: 9 }),
            (Some("bytes=10-"), 100, Partial { start: 10, end: 99 }),
            (Some("bytes=-10"), 100, Partial { start: 90, end: 99 }),
            (Some("bytes=-500"), 100, Partial { start: 0, end: 99 }),
            (Some("bytes=50-5000"), 100, Partial { start: 50, end: 99 }),
            (Some("bytes=100-"), 100, Unsatisfiable),
            (Some("bytes=100-200"), 100, Unsatisfiable),
            (Some("bytes=-0"), 100, Unsatisfiable),
            (Some("bytes=0-1,5-6"), 100, Full),
            (Some("bytes=9-3"), 100, Full),
            (Some("items=0-3"), 100, Full),
            (Some("bytes=abc"), 100, Full),
            (Some("bytes=0-"), 0, Unsatisfiable),
        ];
        for (h, size, want) in cases {
            assert_eq!(parse_range(*h, *size), *want, "{h:?} on {size}");
        }
    }
}
