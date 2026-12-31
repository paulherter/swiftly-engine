//! The HTTP transport for the metadata provider: reqwest with rustls, no redirects (the provider
//! hosts answer directly; a redirect is treated as a failure), capped bodies and short timeouts.
//! Kept here so that the pure `swiftly-net` crate stays free of an HTTP stack.

use std::time::Duration;

use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport, Method, TransportReason};

const API_HOST: &str = "api.themoviedb.org";
const IMAGE_HOST: &str = "image.tmdb.org";
/// Keyless name lookup (aliases, TheTVDB ids) for shows TMDB does not know by the folder name.
const TVMAZE_HOST: &str = "api.tvmaze.com";
/// Keyless artist and album ids for music (MusicBrainz web service).
const MUSICBRAINZ_HOST: &str = engine_meta::musicbrainz::MB_HOST;
/// Keyless sitewide top artists for the "Beliebte Künstler" row (ListenBrainz).
const LISTENBRAINZ_HOST: &str = engine_meta::listenbrainz::LB_HOST;
/// Keyless similar artists (a data set of ListenBrainz).
const LISTENBRAINZ_LABS_HOST: &str = engine_meta::songs::LB_LABS_HOST;
/// Artist pictures for the "Beliebte Künstler" row: Wikidata names the file, Commons serves it.
const WIKIDATA_HOST: &str = engine_meta::artist_pictures::WIKIDATA_HOST;
const COMMONS_HOST: &str = engine_meta::artist_pictures::COMMONS_HOST;
const WIKIMEDIA_UPLOAD_HOST: &str = engine_meta::artist_pictures::UPLOAD_HOST;
const WIKIMEDIA_THUMB_HOST: &str = engine_meta::artist_pictures::THUMB_HOST;
/// Audio fingerprint lookup for music (AcoustID, needs the admin's own key).
const ACOUSTID_HOST: &str = engine_meta::acoustid::ACOUSTID_HOST;
/// Largest answer per request kind.
const MAX_JSON: usize = 5 * 1024 * 1024;
const MAX_IMAGE: usize = 20 * 1024 * 1024;

/// A second layer behind the provider client's own check: https, no port, no user info, and only
/// the TMDB hosts and TVmaze. Returns the body cap for that host.
fn allowed_cap(url: &swiftly_net::Url) -> Option<usize> {
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() {
        return None;
    }
    match url.host_str() {
        Some(API_HOST | TVMAZE_HOST | MUSICBRAINZ_HOST | ACOUSTID_HOST | LISTENBRAINZ_HOST) => {
            Some(MAX_JSON)
        }
        Some(LISTENBRAINZ_LABS_HOST | WIKIDATA_HOST | COMMONS_HOST) => Some(MAX_JSON),
        // The text of library artists: Wikipedia in the allowed languages only.
        Some(h) if engine_meta::artist_pictures::wikipedia_host_ok(h) => Some(MAX_JSON),
        Some(IMAGE_HOST | WIKIMEDIA_UPLOAD_HOST | WIKIMEDIA_THUMB_HOST) => Some(MAX_IMAGE),
        // Music covers: the cover archive and the archive.org hosts it redirects to (the cover
        // proxy checks every hop again and takes at most 3 MiB).
        Some(_) if engine_meta::covers::host_allowed(url) => Some(MAX_IMAGE),
        _ => None,
    }
}

/// Outside connections per host since start (SEC-84): every request this server sends goes
/// through [`Transport::send`], so this is the complete list. A host that is not allowed is
/// counted as `blocked` and never contacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCount {
    pub host: String,
    pub allowed: u64,
    pub blocked: u64,
}

static OUTBOUND: std::sync::Mutex<Vec<HostCount>> = std::sync::Mutex::new(Vec::new());

fn count_outbound(host: &str, allowed: bool) {
    let mut v = OUTBOUND.lock().unwrap_or_else(|p| p.into_inner());
    // Bounded: a flood of made-up hosts can not grow it.
    let i = match v.iter().position(|c| c.host == host) {
        Some(i) => i,
        None if v.len() < 64 => {
            v.push(HostCount {
                host: host.to_owned(),
                allowed: 0,
                blocked: 0,
            });
            v.len() - 1
        }
        None => return,
    };
    if allowed {
        v[i].allowed += 1;
    } else {
        v[i].blocked += 1;
    }
}

/// The outside hosts this process has talked to (or tried to), sorted by name.
pub fn outbound_snapshot() -> Vec<HostCount> {
    let mut v = OUTBOUND.lock().unwrap_or_else(|p| p.into_inner()).clone();
    v.sort_by(|a, b| a.host.cmp(&b.host));
    v
}

#[derive(Clone)]
pub struct Transport {
    client: reqwest::Client,
    /// Told when the API refuses the key.
    on_refused: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

fn other(e: &reqwest::Error) -> ErrorKind {
    // Without the URL: it can carry the API key.
    let text = e.to_string();
    let text = text.split('?').next().unwrap_or("").to_owned();
    ErrorKind::Transport(TransportReason::Other(text))
}

impl Transport {
    pub fn new() -> Result<Self, ErrorKind> {
        let client = reqwest::Client::builder()
            // TVmaze asks every client to name itself.
            .user_agent(concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| other(&e))?;
        Ok(Transport {
            client,
            on_refused: None,
        })
    }

    /// Calls `f` when the API answers 401 or 403 (a refused key).
    #[must_use]
    pub fn on_key_refused(mut self, f: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_refused = Some(std::sync::Arc::new(f));
        self
    }
}

impl HttpTransport for Transport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let cap = allowed_cap(&request.url);
        count_outbound(request.url.host_str().unwrap_or("?"), cap.is_some());
        let Some(cap) = cap else {
            tracing::warn!(
                host = request.url.host_str().unwrap_or("?"),
                "outside connection refused: host is not on the allow list"
            );
            return Err(ErrorKind::InvalidServerUrl);
        };
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut b = self.client.request(method, request.url.clone());
        for (n, v) in &request.headers {
            b = b.header(n, v);
        }
        if let Some(body) = &request.body {
            b = b.body(body.clone());
        }
        if let Some(t) = request.timeout {
            b = b.timeout(t);
        }
        let mut resp = b.send().await.map_err(|e| other(&e.without_url()))?;
        let status = resp.status().as_u16();
        if matches!(status, 401 | 403)
            && request.url.host_str() == Some(API_HOST)
            && let Some(f) = &self.on_refused
        {
            f();
        }
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.to_string(), v.to_owned())))
            .collect();
        let url = Some(resp.url().clone());
        let too_big = || ErrorKind::Transport(TransportReason::Other("answer too large".into()));
        if resp.content_length().is_some_and(|n| n > cap as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| other(&e.without_url()))? {
            if body.len() + chunk.len() > cap {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
            url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(u: &str) -> Option<usize> {
        allowed_cap(&swiftly_net::Url::parse(u).unwrap())
    }

    #[test]
    fn connections_are_counted_per_host_and_refusals_separately() {
        count_outbound("count-test.example", false);
        count_outbound("count-test.example", false);
        count_outbound(API_HOST, true);
        let snap = outbound_snapshot();
        let c = snap
            .iter()
            .find(|c| c.host == "count-test.example")
            .unwrap();
        assert_eq!((c.allowed, c.blocked), (0, 2));
        assert!(snap.iter().any(|c| c.host == API_HOST && c.allowed >= 1));
    }

    #[test]
    fn only_the_two_tmdb_hosts_over_https() {
        assert_eq!(cap("https://api.themoviedb.org/3/x"), Some(MAX_JSON));
        assert_eq!(
            cap("https://api.tvmaze.com/search/shows?q=x"),
            Some(MAX_JSON)
        );
        assert_eq!(cap("http://api.tvmaze.com/search/shows"), None);
        assert_eq!(
            cap("https://image.tmdb.org/t/p/w185/a.jpg"),
            Some(MAX_IMAGE)
        );
        for bad in [
            "http://api.themoviedb.org/3/x",
            "https://api.themoviedb.org:8443/3/x",
            "https://u@api.themoviedb.org/3/x",
            "https://evil.example/3/x",
            "https://api.themoviedb.org.evil.example/",
        ] {
            assert_eq!(cap(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_wikimedia_hosts_for_artist_pictures_are_allowed_over_https_only() {
        assert_eq!(
            cap("https://www.wikidata.org/wiki/Special:EntityData/Q1.json"),
            Some(MAX_JSON)
        );
        assert_eq!(
            cap("https://commons.wikimedia.org/wiki/Special:FilePath/A.jpg?width=320"),
            Some(MAX_JSON)
        );
        assert_eq!(
            cap("https://upload.wikimedia.org/wikipedia/commons/thumb/a.jpg"),
            Some(MAX_IMAGE)
        );
        assert_eq!(
            cap("https://thumb.wikimedia.org/wikipedia/commons/thumb/a.jpg?utm_source=x"),
            Some(MAX_IMAGE)
        );
        assert_eq!(cap("http://upload.wikimedia.org/a.jpg"), None);
        // Wikipedia: only the allowed languages, over https, as an article summary.
        assert_eq!(
            cap("https://de.wikipedia.org/api/rest_v1/page/summary/X"),
            Some(MAX_JSON)
        );
        assert_eq!(cap("http://de.wikipedia.org/wiki/X"), None);
        assert_eq!(cap("https://xx.wikipedia.org/wiki/X"), None);
        assert_eq!(cap("https://de.wikipedia.org.evil.example/wiki/X"), None);
        assert_eq!(cap("https://wikipedia.org/wiki/X"), None);
    }

    /// SEC-2: a reqwest error for a URL with a key never shows the key, with or without `without_url`.
    #[tokio::test]
    async fn reqwest_url_errors_do_not_carry_the_key() {
        let key = "0123456789abcdef0123456789abcdef";
        let e = reqwest::Client::new()
            .get(format!("http://127.0.0.1:1/3/movie/1?api_key={key}"))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .expect_err("nothing listens on port 1");
        for k in [other(&e), other(&e.without_url())] {
            let text = format!("{k:?}");
            assert!(!text.contains(key), "{text}");
            assert!(!text.contains("api_key"), "{text}");
        }
    }
}
