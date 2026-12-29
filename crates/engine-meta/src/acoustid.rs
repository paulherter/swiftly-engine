//! AcoustID lookup (D6): a chromaprint fingerprint in, the matching MusicBrainz recordings out.
//! Needs the admin's own client key (acoustid.org, free); no key is shipped. AcoustID allows at
//! most 3 requests a second. The key is never logged and never part of an error.

use std::sync::Arc;
use std::time::Duration;

use engine_domain::acoustid::AcoustCandidate;
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::tmdb::Limiter;

/// The one host this module talks to.
pub const ACOUSTID_HOST: &str = "api.acoustid.org";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_CANDIDATES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AcoustError {
    #[error("AcoustID is not reachable")]
    Network,
    #[error("AcoustID asks to slow down")]
    RateLimited,
    #[error("AcoustID refuses the key")]
    BadKey,
    #[error("AcoustID answered with an error")]
    Server,
    #[error("AcoustID answered with something unreadable")]
    Parse,
}

impl AcoustError {
    /// Worth trying again later; the file stays in the queue.
    pub fn transient(self) -> bool {
        matches!(
            self,
            AcoustError::Network | AcoustError::RateLimited | AcoustError::Server
        )
    }
}

pub struct AcoustClient<T> {
    transport: T,
    key: String,
    limiter: Arc<Limiter>,
}

impl<T: HttpTransport> AcoustClient<T> {
    /// 3 requests a second.
    pub fn new(transport: T, key: &str) -> Self {
        Self::with_rate(transport, key, 3)
    }

    #[doc(hidden)]
    pub fn with_rate(transport: T, key: &str, per_second: u32) -> Self {
        AcoustClient {
            transport,
            key: key.trim().to_owned(),
            limiter: Arc::new(Limiter::new(per_second)),
        }
    }

    /// The candidates for one fingerprint (base64 text) of a track that lasts `duration_secs`.
    pub async fn lookup(
        &self,
        fingerprint: &str,
        duration_secs: u32,
    ) -> Result<Vec<AcoustCandidate>, AcoustError> {
        let mut url = Url::parse(&format!("https://{ACOUSTID_HOST}/v2/lookup"))
            .map_err(|_| AcoustError::Parse)?;
        url.query_pairs_mut()
            .append_pair("client", &self.key)
            .append_pair("meta", "recordings releases")
            .append_pair("duration", &duration_secs.to_string())
            .append_pair("fingerprint", fingerprint)
            .append_pair("format", "json");
        self.limiter.wait().await;
        let mut req = HttpRequest::new(Method::Get, url);
        req.set_header(
            "User-Agent",
            concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION")),
        );
        req.set_header("Accept", "application/json");
        req.timeout = Some(Duration::from_secs(20));
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(|_| AcoustError::Network)?;
        match resp.status {
            200..=299 => {}
            429 => return Err(AcoustError::RateLimited),
            // AcoustID answers a bad client key with 400 and an error body.
            400 | 401 | 403 => {
                return Err(match parse_error_code(&resp.body) {
                    Some(4 | 6) => AcoustError::BadKey,
                    _ => AcoustError::Server,
                });
            }
            _ => return Err(AcoustError::Server),
        }
        if resp.body.len() > MAX_BYTES {
            return Err(AcoustError::Parse);
        }
        parse_lookup(&resp.body)
    }
}

fn parse_error_code(body: &[u8]) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v.pointer("/error/code")?.as_i64()
}

/// Reads an AcoustID answer into candidates, best score first. A result without recordings is
/// dropped; a recording without title or artist is dropped (nothing to show).
pub fn parse_lookup(body: &[u8]) -> Result<Vec<AcoustCandidate>, AcoustError> {
    let v: serde_json::Value = serde_json::from_slice(body).map_err(|_| AcoustError::Parse)?;
    match v.get("status").and_then(|s| s.as_str()) {
        Some("ok") => {}
        Some("error") => {
            return Err(match v.pointer("/error/code").and_then(|c| c.as_i64()) {
                Some(4 | 6) => AcoustError::BadKey,
                Some(5 | 7) => AcoustError::Server,
                _ => AcoustError::Parse,
            });
        }
        _ => return Err(AcoustError::Parse),
    }
    let mut out = Vec::new();
    for r in v
        .get("results")
        .and_then(|r| r.as_array())
        .map_or(&[][..], |a| a.as_slice())
    {
        let score = r.get("score").and_then(|s| s.as_f64()).unwrap_or(0.0);
        for rec in r
            .get("recordings")
            .and_then(|r| r.as_array())
            .map_or(&[][..], |a| a.as_slice())
        {
            let (Some(id), Some(title)) = (
                rec.get("id")
                    .and_then(|i| i.as_str())
                    .filter(|i| is_uuid(i)),
                rec.get("title")
                    .and_then(|t| t.as_str())
                    .filter(|t| !t.is_empty()),
            ) else {
                continue;
            };
            let artist = rec
                .get("artists")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.get("name").and_then(|n| n.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if artist.is_empty() {
                continue;
            }
            let rel = rec
                .get("releases")
                .and_then(|a| a.as_array())
                .and_then(|a| {
                    a.iter()
                        .find(|x| x.get("id").and_then(|i| i.as_str()).is_some_and(is_uuid))
                });
            out.push(AcoustCandidate {
                score,
                recording_id: id.to_owned(),
                release_id: rel
                    .and_then(|x| x.get("id"))
                    .and_then(|i| i.as_str())
                    .map(str::to_owned),
                title: title.to_owned(),
                artist,
                album: rel
                    .and_then(|x| x.get("title"))
                    .and_then(|i| i.as_str())
                    .map(str::to_owned),
            });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(MAX_CANDIDATES);
    Ok(out)
}

fn is_uuid(s: &str) -> bool {
    crate::musicbrainz::is_uuid(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftly_net::{HttpResponse, MockTransport};

    const REC: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
    const REL: &str = "6b9f3b3e-2d56-4c0f-9d9e-0c7f5b0a1111";
    const OK: &str = r#"{"status":"ok","results":[
      {"id":"x","score":0.97,"recordings":[{"id":"b1a9c0e9-d987-4042-ae91-78d6a3267d69","title":"Song","artists":[{"name":"Band"},{"name":"Guest"}],
        "releases":[{"id":"6b9f3b3e-2d56-4c0f-9d9e-0c7f5b0a1111","title":"Album"}]}]},
      {"id":"y","score":0.4,"recordings":[{"id":"not-a-uuid","title":"Bad","artists":[{"name":"Z"}]}]},
      {"id":"z","score":0.6}]}"#;

    #[derive(Clone)]
    struct Shared(Arc<MockTransport>);
    impl HttpTransport for Shared {
        async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
            self.0.send(r).await
        }
    }

    fn client(m: &Arc<MockTransport>) -> AcoustClient<Shared> {
        AcoustClient::with_rate(Shared(Arc::clone(m)), "  testkey123 ", 1000)
    }

    #[test]
    fn an_answer_is_read_into_candidates() {
        let c = parse_lookup(OK.as_bytes()).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].recording_id, REC);
        assert_eq!(c[0].release_id.as_deref(), Some(REL));
        assert_eq!(c[0].artist, "Band, Guest");
        assert_eq!(c[0].album.as_deref(), Some("Album"));
        assert!((c[0].score - 0.97).abs() < 1e-9);
    }

    #[test]
    fn errors_and_junk_are_told_apart() {
        let bad = br#"{"status":"error","error":{"code":4,"message":"invalid API key"}}"#;
        assert_eq!(parse_lookup(bad), Err(AcoustError::BadKey));
        assert_eq!(parse_lookup(b"nope"), Err(AcoustError::Parse));
        assert_eq!(parse_lookup(br#"{"status":"ok"}"#).unwrap(), vec![]);
    }

    #[tokio::test]
    async fn the_lookup_sends_key_duration_and_fingerprint_to_the_one_host() {
        let m = Arc::new(MockTransport::new().route("/v2/lookup", 200, OK));
        let got = client(&m).lookup("AQAAE0mk", 215).await.unwrap();
        assert_eq!(got.len(), 1);
        let reqs = m.requests();
        let u = reqs[0].url.as_str().to_owned();
        assert!(u.starts_with("https://api.acoustid.org/v2/lookup?"), "{u}");
        assert!(u.contains("client=testkey123"), "key is trimmed: {u}");
        assert!(
            u.contains("duration=215") && u.contains("fingerprint=AQAAE0mk"),
            "{u}"
        );
    }

    #[tokio::test]
    async fn status_codes_map_to_errors_and_the_key_never_shows_in_them() {
        let m = Arc::new(MockTransport::new().route(
            "/v2/lookup",
            400,
            r#"{"status":"error","error":{"code":4,"message":"invalid API key"}}"#,
        ));
        let e = client(&m).lookup("AQ", 1).await.unwrap_err();
        assert_eq!(e, AcoustError::BadKey);
        assert!(!format!("{e} {e:?}").contains("testkey"));
        assert!(!e.transient());
        let m = Arc::new(MockTransport::new().route("/v2/lookup", 429, "{}"));
        let e = client(&m).lookup("AQ", 1).await.unwrap_err();
        assert!(e.transient());
    }

    #[tokio::test]
    async fn the_limiter_keeps_three_a_second() {
        let m = Arc::new(MockTransport::new().route("/v2/lookup", 200, OK));
        let c = AcoustClient::with_rate(Shared(Arc::clone(&m)), "k", 3);
        let t = std::time::Instant::now();
        for _ in 0..4 {
            c.lookup("AQ", 1).await.unwrap();
        }
        // Four calls at 3/s: at least three gaps of a third of a second.
        assert!(
            t.elapsed() >= Duration::from_millis(950),
            "{:?}",
            t.elapsed()
        );
    }
}
