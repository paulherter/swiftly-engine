//! Version order. Tags may start with `v`. An unparsable version is never newer than anything.

use semver::Version;

/// Parses `1.2.3`, `v1.2.3` and `1.2.3-beta.1`.
#[must_use]
pub fn parse(text: &str) -> Option<Version> {
    Version::parse(text.trim().trim_start_matches('v')).ok()
}

/// True when `a` is strictly newer than `b`; false when either does not parse.
#[must_use]
pub fn newer(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

/// True when `a` is the same or newer than `b`; false when either does not parse.
#[must_use]
pub fn at_least(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a >= b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_of_prereleases() {
        assert!(newer("0.1.0-alpha.2", "0.1.0-alpha.1"));
        assert!(newer("0.1.0-beta.1", "0.1.0-alpha.9"));
        assert!(newer("0.1.0", "0.1.0-beta.1"));
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(at_least("0.1.0", "0.1.0"));
        assert!(!newer("junk", "0.1.0") && !newer("0.1.0", "junk"));
    }
}
