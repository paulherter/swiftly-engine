//! Prowlarr client for Usenet music requests: the admin's own Prowlarr is the one place that
//! knows the indexers (Newznab). The engine only asks it to search and reads the releases back;
//! the download itself goes to SABnzbd (`sabnzbd.rs`). Same transport rules as the other arr
//! clients (one origin, no redirects, capped answers, key only in the `X-Api-Key` header).

use serde_json::Value;
use swiftly_net::{HttpTransport, Url};

use crate::arr::{ArrError, ArrHttp, Fut};
use crate::net::{ArrTransport, parse_base_url};

/// Newznab category "Audio" (3000 and its sub categories).
const AUDIO: &str = "3000";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProwlarrStatus {
    pub version: String,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub guid: String,
    pub title: String,
    pub size: u64,
    /// Where SABnzbd fetches the NZB from (Prowlarr's own address, with its own token).
    pub download_url: String,
    pub indexer: String,
}

pub trait ProwlarrApi: Send + Sync {
    fn status(&self) -> Fut<'_, ProwlarrStatus>;
    /// Usenet releases in the audio categories for the text, best guess first as Prowlarr
    /// sorts them.
    fn search(&self, text: &str) -> Fut<'_, Vec<Release>>;
}

pub trait ProwlarrConnector: Send + Sync {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn ProwlarrApi>, ArrError>;
}

pub struct HttpProwlarrConnector;

impl ProwlarrConnector for HttpProwlarrConnector {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn ProwlarrApi>, ArrError> {
        let base = parse_base_url(url).map_err(ArrError::Invalid)?;
        let t = ArrTransport::new(&base).map_err(|_| ArrError::Network("no HTTP client".into()))?;
        Ok(Box::new(ProwlarrClient::new(t, base, key)))
    }
}

pub struct ProwlarrClient<T> {
    h: ArrHttp<T>,
}

/// Never prints the key.
impl<T> std::fmt::Debug for ProwlarrClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProwlarrClient")
            .field("host", &self.h.base.host_str())
            .finish_non_exhaustive()
    }
}

/// `GET /search`: an array of releases. Torrent hits and entries without a link are dropped.
pub fn parse_releases(v: &Value) -> Result<Vec<Release>, ArrError> {
    let list = v.as_array().ok_or(ArrError::Parse)?;
    let text = |r: &Value, k: &str| {
        r.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|s| !s.is_empty())
    };
    Ok(list
        .iter()
        .filter_map(|r| {
            let usenet = r
                .get("protocol")
                .and_then(Value::as_str)
                .is_some_and(|p| p.eq_ignore_ascii_case("usenet"));
            if !usenet {
                return None;
            }
            let download_url = text(r, "downloadUrl")?;
            Some(Release {
                guid: text(r, "guid").unwrap_or_else(|| download_url.clone()),
                title: text(r, "title")?,
                size: r.get("size").and_then(Value::as_u64).unwrap_or(0),
                download_url,
                indexer: text(r, "indexer").unwrap_or_default(),
            })
        })
        .collect())
}

impl<T: HttpTransport> ProwlarrClient<T> {
    pub fn new(t: T, base: Url, key: &str) -> Self {
        ProwlarrClient {
            h: ArrHttp {
                t,
                base,
                key: key.to_owned(),
                api: "v1",
            },
        }
    }

    pub fn transport(&self) -> &T {
        &self.h.t
    }

    async fn do_status(&self) -> Result<ProwlarrStatus, ArrError> {
        let v = self.h.get("/system/status", &[]).await?;
        let version = v
            .get("version")
            .and_then(Value::as_str)
            .ok_or(ArrError::NotFound)?;
        Ok(ProwlarrStatus {
            version: version.to_owned(),
        })
    }

    async fn do_search(&self, text: &str) -> Result<Vec<Release>, ArrError> {
        let v = self
            .h
            .get(
                "/search",
                &[
                    ("query", text),
                    ("type", "search"),
                    ("categories", AUDIO),
                    ("limit", "100"),
                ],
            )
            .await?;
        parse_releases(&v)
    }
}

impl<T: HttpTransport + 'static> ProwlarrApi for ProwlarrClient<T> {
    fn status(&self) -> Fut<'_, ProwlarrStatus> {
        Box::pin(self.do_status())
    }
    fn search(&self, text: &str) -> Fut<'_, Vec<Release>> {
        let text = text.to_owned();
        Box::pin(async move { self.do_search(&text).await })
    }
}
