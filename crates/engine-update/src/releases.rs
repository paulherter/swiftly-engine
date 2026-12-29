//! Reads the answer of the GitHub releases API (`GET /repos/<owner>/<repo>/releases`). Pure: the
//! network call lives in the server. Only what is needed is kept: the version, when it was
//! published, the page of the release and the names and addresses of its files.

use serde::{Deserialize, Serialize};

/// A file of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseFile {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// The newest release this engine follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Without a leading `v`.
    pub version: String,
    /// The release page, for the admin.
    pub page: String,
    /// Unix seconds; 0 when the date is missing.
    pub published_at: i64,
    pub files: Vec<ReleaseFile>,
}

#[derive(Deserialize)]
struct RawFile {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<RawFile>,
}

/// The channel of a server that runs `current`: does it take prereleases?
#[must_use]
pub fn follows_betas(current: &str) -> bool {
    crate::version::parse(current).is_some_and(|v| !v.pre.is_empty())
}

/// The newest release for a server that runs `current`: the highest version that is not a draft;
/// prereleases count only when `current` is a prerelease too (alpha and beta users follow their
/// channel). `None` when the text is not a release list or holds no usable release.
#[must_use]
pub fn newest(json: &[u8], current: &str) -> Option<Release> {
    let raw: Vec<RawRelease> = serde_json::from_slice(json).ok()?;
    let current_pre = follows_betas(current);
    raw.into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = crate::version::parse(&r.tag_name)?;
            // A prerelease tag may also be flagged by the version itself.
            let is_pre = r.prerelease || !v.pre.is_empty();
            if is_pre && !current_pre {
                return None;
            }
            Some((v, r))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(v, r)| Release {
            version: v.to_string(),
            page: r.html_url,
            published_at: r.published_at.as_deref().and_then(parse_time).unwrap_or(0),
            files: r
                .assets
                .into_iter()
                .filter(|f| !f.browser_download_url.is_empty())
                .map(|f| ReleaseFile {
                    name: f.name,
                    url: f.browser_download_url,
                    size: f.size,
                })
                .collect(),
        })
}

/// `2026-12-21T10:00:00Z` to unix seconds (UTC only, which is what GitHub sends).
#[must_use]
pub fn parse_time(text: &str) -> Option<i64> {
    let t = text.trim().strip_suffix('Z')?;
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day) = (
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
    );
    let time = time.split('.').next()?;
    let mut t = time.split(':');
    let (hh, mm, ss) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"[
      {"tag_name":"v0.3.0-beta.1","prerelease":true,"html_url":"u3","published_at":"2026-12-20T00:00:00Z","assets":[]},
      {"tag_name":"v0.2.0","html_url":"https://github.com/x/y/releases/tag/v0.2.0","published_at":"2026-12-01T12:30:00Z",
       "assets":[{"name":"manifest.json","browser_download_url":"https://github.com/m","size":10}]},
      {"tag_name":"v0.9.0","draft":true,"html_url":"d"},
      {"tag_name":"nightly","html_url":"n"},
      {"tag_name":"v0.1.0","html_url":"u1"}
    ]"#;

    #[test]
    fn stable_server_ignores_prereleases_and_drafts() {
        let r = newest(LIST.as_bytes(), "0.1.0").expect("a release");
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.files.len(), 1);
        assert_eq!(r.files[0].name, "manifest.json");
        assert_eq!(r.published_at, 1_796_128_200);
    }

    #[test]
    fn prerelease_server_follows_its_channel() {
        let r = newest(LIST.as_bytes(), "0.1.0-alpha.1").expect("a release");
        assert_eq!(r.version, "0.3.0-beta.1");
    }

    #[test]
    fn junk_gives_nothing() {
        assert!(newest(b"{}", "0.1.0").is_none());
        assert!(newest(b"[]", "0.1.0").is_none());
        assert!(newest(b"not json", "0.1.0").is_none());
        assert!(parse_time("yesterday").is_none());
    }
}
