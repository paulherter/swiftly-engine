//! Pictures of artists that are not in the library, for the "Beliebte Künstler" row. No key and no
//! account: MusicBrainz lists an artist's outside links (`url-rels`); the Wikidata item behind them
//! names a picture (`P18`), and Wikimedia Commons serves that file as a thumbnail. The engine does
//! all of it and keeps the result on disk, so the page only ever loads its own address.
//!
//! Rules kept here: the caller gives an id, never an address; MusicBrainz is asked through the
//! shared one-request-a-second limiter with the program's User-Agent; the Wikimedia hosts are fixed
//! (`www.wikidata.org`, `commons.wikimedia.org`, `upload.wikimedia.org`, `thumb.wikimedia.org`, https, no port, no user
//! info); redirects are followed by hand and every hop is checked again; a picture is capped and
//! sniffed from its bytes. A found picture stays on disk for 7 days, "no picture" for a day; a
//! failure that may pass (network, throttle) is not remembered.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use engine_domain::music_requests::{ArtistPictureSource, CoverFut, CoverImage};
use engine_domain::{EngineError, Result};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};
use tokio::sync::Semaphore;

use crate::covers::sniff;
use crate::mb_line::Urgency;
use crate::musicbrainz::{MbError, MusicBrainzClient, is_uuid};

pub const WIKIDATA_HOST: &str = "www.wikidata.org";
pub const COMMONS_HOST: &str = "commons.wikimedia.org";
pub const UPLOAD_HOST: &str = "upload.wikimedia.org";
/// Where Commons' `Special:Redirect/file` sends a thumbnail request.
pub const THUMB_HOST: &str = "thumb.wikimedia.org";
const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));
/// Width asked from Commons: sharp on a 160 px tile at 2x.
const THUMB_WIDTH: u32 = 320;
const MAX_PICTURE_BYTES: usize = 2 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 5 * 1024 * 1024;
const MAX_HOPS: usize = 4;
const HIT_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const MISS_TTL: Duration = Duration::from_secs(24 * 3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Most files kept; the oldest go first.
const KEEP_FILES: usize = 600;
const PARALLEL: usize = 2;

/// An address the pictures may come from: https, no port, no user info, one of the Wikimedia hosts.
pub fn host_allowed(u: &Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && matches!(
            u.host_str(),
            Some(WIKIDATA_HOST | COMMONS_HOST | UPLOAD_HOST | THUMB_HOST)
        )
}

/// Languages whose Wikipedia may be asked for an artist's text (`<lang>.wikipedia.org`).
pub const PROFILE_LANGS: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "sv", "da", "nb", "fi", "pl", "cs", "ru", "tr", "ja",
    "ko", "zh",
];

/// The language to ask Wikipedia in: the server's metadata language (`de`, `de-DE`, `de_DE`) if it
/// is one of [`PROFILE_LANGS`], else `en`.
pub fn profile_lang(setting: &str) -> &'static str {
    let l = setting
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    PROFILE_LANGS
        .iter()
        .find(|k| **k == l)
        .copied()
        .unwrap_or("en")
}

/// `<lang>.wikipedia.org` for one of [`PROFILE_LANGS`].
pub fn wikipedia_host_ok(host: &str) -> bool {
    host.strip_suffix(".wikipedia.org")
        .is_some_and(|l| PROFILE_LANGS.contains(&l))
}

/// [`host_allowed`] plus the Wikipedia of the allowed languages: the hosts of the library
/// artists' profile pass.
pub fn profile_host_allowed(u: &Url) -> bool {
    host_allowed(u)
        || (u.scheme() == "https"
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str().is_some_and(wikipedia_host_ok))
}

fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A file name that is safe to put into a Commons address.
fn clean_file_name(n: &str) -> Option<String> {
    let n = n.trim().replace('_', " ");
    (!n.is_empty()
        && n.chars().count() <= 240
        && !n
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#')))
    .then_some(n)
}

/// The Commons file an artist's `image` link points to, if it has one.
pub fn commons_file_from_rels(v: &serde_json::Value) -> Option<String> {
    v["relations"].as_array()?.iter().find_map(|r| {
        if r["type"].as_str() != Some("image") {
            return None;
        }
        commons_file_of_page(r["url"]["resource"].as_str()?)
    })
}

/// The Wikidata id (`Q123`) an artist's `wikidata` link points to.
pub fn wikidata_id_from_rels(v: &serde_json::Value) -> Option<String> {
    v["relations"].as_array()?.iter().find_map(|r| {
        if r["type"].as_str() != Some("wikidata") {
            return None;
        }
        let u = Url::parse(r["url"]["resource"].as_str()?).ok()?;
        let q = u.path().strip_prefix("/wiki/")?;
        is_qid(q).then(|| q.to_owned())
    })
}

/// The picture file (`P18`) of a Wikidata entity answer; a preferred statement wins.
pub fn p18_file(v: &serde_json::Value, qid: &str) -> Option<String> {
    let claims = v["entities"][qid]["claims"]["P18"].as_array()?;
    let pick = claims
        .iter()
        .find(|c| c["rank"].as_str() == Some("preferred"))
        .or_else(|| {
            claims
                .iter()
                .find(|c| c["rank"].as_str() != Some("deprecated"))
        })?;
    clean_file_name(pick["mainsnak"]["datavalue"]["value"].as_str()?)
}

/// Where Wikidata says which of its entries carries this MusicBrainz id (`P434`): the way to an artist
/// whose address at MusicBrainz does not answer.
pub(crate) fn wikidata_search_url(mbid: &str) -> Option<Url> {
    let mut url = Url::parse(&format!("https://{WIKIDATA_HOST}/w/api.php")).ok()?;
    url.query_pairs_mut()
        .append_pair("action", "query")
        .append_pair("list", "search")
        .append_pair("srsearch", &format!("haswbstatement:P434={mbid}"))
        .append_pair("srlimit", "2")
        .append_pair("format", "json")
        .append_pair("formatversion", "2");
    Some(url)
}

/// The one entry of a [`wikidata_search_url`] answer; two entries for one artist say nothing sure.
pub(crate) fn wikidata_id_from_search(v: &serde_json::Value) -> Option<String> {
    match v["query"]["search"].as_array()?.as_slice() {
        [one] => one["title"]
            .as_str()
            .filter(|q| is_qid(q))
            .map(str::to_owned),
        _ => None,
    }
}

pub(crate) fn is_qid(q: &str) -> bool {
    q.strip_prefix('Q')
        .is_some_and(|d| !d.is_empty() && d.len() <= 12 && d.chars().all(|c| c.is_ascii_digit()))
}

/// Only the pictures of a Wikidata entry, in the shape [`p18_file`] reads once it is wrapped.
pub(crate) fn wikidata_pictures_url(qid: &str) -> Option<Url> {
    let mut url = Url::parse(&format!("https://{WIKIDATA_HOST}/w/api.php")).ok()?;
    url.query_pairs_mut()
        .append_pair("action", "wbgetclaims")
        .append_pair("entity", qid)
        .append_pair("property", "P18")
        .append_pair("format", "json");
    Some(url)
}

/// The file name in the address of its Commons page (`.../wiki/File:Band_live.jpg`).
pub(crate) fn commons_file_of_page(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    if u.host_str() != Some(COMMONS_HOST) {
        return None;
    }
    clean_file_name(&unescape(u.path().strip_prefix("/wiki/File:")?)?)
}

/// Why a checked GET gave nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GetFail {
    /// May pass: no connection, a timeout, a 5xx or a 429.
    Retry,
    /// Comes again every time: a body over the cap, a 4xx (not 429), a bad redirect or host.
    Fixed,
}

/// One GET with every redirect hop checked by `allowed`. `Ok(None)` is a 404/410.
pub(crate) async fn get_checked<T: HttpTransport>(
    transport: &T,
    url: Url,
    accept: &str,
    cap: usize,
    allowed: fn(&Url) -> bool,
) -> Result<Option<Vec<u8>>> {
    get_checked_kind(transport, url, accept, cap, allowed)
        .await
        .map_err(|_| EngineError::External {
            provider: "wikimedia".into(),
        })
}

/// [`get_checked`] that also says whether a failure is worth a retry.
pub(crate) async fn get_checked_kind<T: HttpTransport>(
    transport: &T,
    mut url: Url,
    accept: &str,
    cap: usize,
    allowed: fn(&Url) -> bool,
) -> std::result::Result<Option<Vec<u8>>, GetFail> {
    for _ in 0..=MAX_HOPS {
        if !allowed(&url) {
            tracing::warn!(
                provider = "wikimedia",
                step = "host check",
                host = url.host_str().unwrap_or("?"),
                "artist fetch: host is not allowed"
            );
            return Err(GetFail::Fixed);
        }
        let host = url.host_str().unwrap_or("?").to_owned();
        let mut req = HttpRequest::new(Method::Get, url.clone());
        req.set_header("User-Agent", USER_AGENT);
        req.set_header("Accept", accept);
        req.timeout = Some(FETCH_TIMEOUT);
        let resp = transport.send(req).await.map_err(|e| {
            tracing::warn!(provider = "wikimedia", step = "send", host = %host, error = ?e, "artist fetch: no answer");
            GetFail::Retry
        })?;
        match resp.status {
            200 => {
                return if resp.body.len() > cap {
                    tracing::warn!(provider = "wikimedia", step = "body", host = %host, status = 200, "artist fetch: body over the cap");
                    Err(GetFail::Fixed)
                } else {
                    Ok(Some(resp.body))
                };
            }
            404 | 410 => return Ok(None),
            301 | 302 | 303 | 307 | 308 => {
                url = resp
                    .header("location")
                    .and_then(|l| url.join(l.trim()).ok())
                    .ok_or_else(|| {
                        tracing::warn!(provider = "wikimedia", step = "redirect", host = %host, status = resp.status, "artist fetch: redirect without a usable Location");
                        GetFail::Fixed
                    })?;
            }
            429 => {
                tracing::warn!(provider = "wikimedia", step = "get", host = %host, status = 429, "artist fetch: throttled");
                return Err(GetFail::Retry);
            }
            400..=499 => {
                tracing::warn!(provider = "wikimedia", step = "get", host = %host, status = resp.status, "artist fetch: refused");
                return Err(GetFail::Fixed);
            }
            st => {
                tracing::warn!(provider = "wikimedia", step = "get", host = %host, status = st, "artist fetch: server error");
                return Err(GetFail::Retry);
            }
        }
    }
    tracing::warn!(
        provider = "wikimedia",
        step = "redirect",
        "artist fetch: too many redirects"
    );
    Err(GetFail::Fixed)
}

/// The Commons address of a file as a thumbnail `width` wide.
pub(crate) fn commons_thumb_url(file: &str, width: u32) -> Option<Url> {
    let mut url = Url::parse(&format!("https://{COMMONS_HOST}/wiki/")).ok()?;
    if let Ok(mut seg) = url.path_segments_mut() {
        seg.pop_if_empty().push("Special:FilePath").push(file);
    }
    url.query_pairs_mut()
        .append_pair("width", &width.to_string());
    Some(url)
}

pub(crate) const PICTURE_BYTES: usize = MAX_PICTURE_BYTES;
pub(crate) const JSON_BYTES: usize = MAX_JSON_BYTES;
pub(crate) const THUMB: u32 = THUMB_WIDTH;

/// The title of the Wikipedia article (sitelink `<lang>wiki`) of a Wikidata entity answer.
pub fn sitelink_title(v: &serde_json::Value, qid: &str, lang: &str) -> Option<String> {
    let t = v["entities"][qid]["sitelinks"][format!("{lang}wiki")]["title"].as_str()?;
    clean_title(t)
}

/// An article title that is safe to put into a Wikipedia address (a `/` is fine: AC/DC).
fn clean_title(t: &str) -> Option<String> {
    let t = t.trim();
    (!t.is_empty() && t.chars().count() <= 240 && !t.chars().any(|c| c.is_control() || c == '#'))
        .then(|| t.to_owned())
}

pub struct ArtistPictures<T> {
    transport: T,
    mb: MusicBrainzClient<T>,
    dir: PathBuf,
    gate: Semaphore,
}

impl<T: HttpTransport + Clone> ArtistPictures<T> {
    pub fn new(transport: T, dir: PathBuf) -> Self {
        ArtistPictures {
            mb: MusicBrainzClient::new(transport.clone()).at(Urgency::Pictures),
            transport,
            dir,
            gate: Semaphore::new(PARALLEL),
        }
    }

    /// For tests: the MusicBrainz limiter allows `per_second` requests.
    #[doc(hidden)]
    pub fn with_rate(transport: T, dir: PathBuf, per_second: u32) -> Self {
        ArtistPictures {
            mb: MusicBrainzClient::with_rate(transport.clone(), per_second),
            transport,
            dir,
            gate: Semaphore::new(PARALLEL),
        }
    }
}

impl<T: HttpTransport> ArtistPictures<T> {
    fn external() -> EngineError {
        EngineError::External {
            provider: "wikimedia".into(),
        }
    }

    fn age(path: &Path) -> Option<Duration> {
        let m = std::fs::metadata(path).ok()?.modified().ok()?;
        Some(SystemTime::now().duration_since(m).unwrap_or_default())
    }

    fn on_disk(&self, key: &str) -> Option<Option<CoverImage>> {
        let img = self.dir.join(format!("{key}.img"));
        if Self::age(&img).is_some_and(|a| a < HIT_TTL)
            && let Ok(bytes) = std::fs::read(&img)
            && let Some(content_type) = sniff(&bytes)
        {
            return Some(Some(CoverImage {
                bytes,
                content_type,
            }));
        }
        if Self::age(&self.dir.join(format!("{key}.none"))).is_some_and(|a| a < MISS_TTL) {
            return Some(None);
        }
        None
    }

    /// The picture on disk, however old.
    fn old(&self, key: &str) -> Option<CoverImage> {
        let bytes = std::fs::read(self.dir.join(format!("{key}.img"))).ok()?;
        let content_type = sniff(&bytes)?;
        Some(CoverImage {
            bytes,
            content_type,
        })
    }

    /// Writes a hit or a miss marker; runs on the blocking pool (the prune scans the folder).
    fn store(dir: &Path, key: &str, bytes: Option<&[u8]>) {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let (name, data) = match bytes {
            Some(b) => (format!("{key}.img"), b),
            None => (format!("{key}.none"), &[][..]),
        };
        let tmp = dir.join(format!("{name}.tmp"));
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(&name));
        }
        let _ = std::fs::remove_file(&tmp);
        Self::prune(dir);
    }

    /// Keeps the folder to the newest [`KEEP_FILES`] files.
    fn prune(dir: &Path) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, PathBuf)> = rd
            .filter_map(|e| {
                let e = e.ok()?;
                let m = e.metadata().ok()?;
                m.is_file()
                    .then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
            })
            .collect();
        if files.len() <= KEEP_FILES {
            return;
        }
        files.sort();
        let extra = files.len() - KEEP_FILES;
        for (_, p) in files.into_iter().take(extra) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// One GET with every redirect hop checked against the host list.
    async fn get(&self, url: Url, accept: &str, cap: usize) -> Result<Option<Vec<u8>>> {
        get_checked(&self.transport, url, accept, cap, host_allowed).await
    }

    /// The picture file name for an artist: the `image` link, else Wikidata `P18`. `Ok(None)` is a
    /// sure "none"; a failure that may pass is an error.
    async fn file_name(&self, mbid: &str) -> Result<Option<String>> {
        let rels = match self.mb.artist_url_rels(mbid).await {
            Ok(v) => v,
            Err(MbError::NotFound) => return Ok(None),
            Err(e) => {
                tracing::warn!(provider = "musicbrainz", step = "url-rels", error = %e, "artist picture: lookup failed");
                return if matches!(e, MbError::Parse) {
                    Ok(None)
                } else {
                    Err(Self::external())
                };
            }
        };
        if let Some(f) = commons_file_from_rels(&rels) {
            return Ok(Some(f));
        }
        let Some(qid) = wikidata_id_from_rels(&rels) else {
            return Ok(None);
        };
        let url = Url::parse(&format!(
            "https://{WIKIDATA_HOST}/wiki/Special:EntityData/{qid}.json"
        ))
        .map_err(|_| Self::external())?;
        let Some(body) = self.get(url, "application/json", MAX_JSON_BYTES).await? else {
            return Ok(None);
        };
        let v: serde_json::Value = serde_json::from_slice(&body).map_err(|_| Self::external())?;
        Ok(p18_file(&v, &qid))
    }

    async fn fetch(&self, mbid: &str) -> Result<Option<CoverImage>> {
        let Some(file) = self.file_name(mbid).await? else {
            return Ok(None);
        };
        let url = commons_thumb_url(&file, THUMB_WIDTH).ok_or_else(Self::external)?;
        let Some(bytes) = self.get(url, "image/*", MAX_PICTURE_BYTES).await? else {
            return Ok(None);
        };
        // A picture the browser can not show (an SVG, a page) is no picture.
        let Some(content_type) = sniff(&bytes) else {
            return Ok(None);
        };
        Ok(Some(CoverImage {
            bytes,
            content_type,
        }))
    }

    pub async fn picture(&self, mbid: &str) -> Result<Option<CoverImage>> {
        if !is_uuid(mbid) {
            return Err(EngineError::invalid("mbid", "not an id"));
        }
        let key = mbid.to_ascii_lowercase();
        if let Some(hit) = self.on_disk(&key) {
            return Ok(hit);
        }
        let _slot = self.gate.acquire().await.map_err(|_| Self::external())?;
        if let Some(hit) = self.on_disk(&key) {
            return Ok(hit);
        }
        let found = match self.fetch(&key).await {
            Ok(f) => f,
            // It does not answer: the old picture is better than none.
            Err(e) => return self.old(&key).map(Some).ok_or(e),
        };
        let dir = self.dir.clone();
        let found = tokio::task::spawn_blocking(move || {
            Self::store(&dir, &key, found.as_ref().map(|c| c.bytes.as_slice()));
            found
        })
        .await
        .map_err(|_| Self::external())?;
        Ok(found)
    }
}

impl<T: HttpTransport + 'static> ArtistPictureSource for ArtistPictures<T> {
    fn picture(&self, mbid: String) -> CoverFut<'_> {
        Box::pin(async move { ArtistPictures::picture(self, &mbid).await })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use swiftly_net::{HttpResponse, MockTransport};

    use super::*;

    #[derive(Clone)]
    struct Shared(Arc<MockTransport>);
    impl HttpTransport for Shared {
        async fn send(
            &self,
            r: HttpRequest,
        ) -> std::result::Result<HttpResponse, swiftly_net::ErrorKind> {
            self.0.send(r).await
        }
    }

    const ID: &str = "bbbbbbbb-2222-3333-4444-555555555555";
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    const RELS_WIKIDATA: &str = r#"{"relations":[
        {"type":"official homepage","url":{"resource":"https://band.example/"}},
        {"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Q42"}}]}"#;
    const RELS_IMAGE: &str = r#"{"relations":[
        {"type":"image","url":{"resource":"https://commons.wikimedia.org/wiki/File:The_Band_%C3%A9.jpg"}}]}"#;
    const ENTITY: &str = r#"{"entities":{"Q42":{"claims":{"P18":[
        {"rank":"normal","mainsnak":{"datavalue":{"value":"Other.jpg"}}},
        {"rank":"preferred","mainsnak":{"datavalue":{"value":"Band live.jpg"}}}]}}}}"#;

    fn redirect(to: &str) -> HttpResponse {
        let mut r = HttpResponse::new(302, "");
        r.headers.push(("Location".into(), to.into()));
        r
    }

    fn svc(m: &Arc<MockTransport>, dir: &Path) -> ArtistPictures<Shared> {
        ArtistPictures::with_rate(Shared(Arc::clone(m)), dir.to_path_buf(), 100)
    }

    #[test]
    fn the_links_are_read_from_canned_answers() {
        let rels: serde_json::Value = serde_json::from_str(RELS_IMAGE).unwrap();
        assert_eq!(
            commons_file_from_rels(&rels).as_deref(),
            Some("The Band é.jpg")
        );
        assert_eq!(wikidata_id_from_rels(&rels), None);
        let rels: serde_json::Value = serde_json::from_str(RELS_WIKIDATA).unwrap();
        assert_eq!(wikidata_id_from_rels(&rels).as_deref(), Some("Q42"));
        assert_eq!(commons_file_from_rels(&rels), None);
        let ent: serde_json::Value = serde_json::from_str(ENTITY).unwrap();
        assert_eq!(p18_file(&ent, "Q42").as_deref(), Some("Band live.jpg"));
        assert_eq!(p18_file(&ent, "Q43"), None);
        // Odd links are no picture.
        for bad in [
            r#"{"relations":[{"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Qx"}}]}"#,
            r#"{"relations":[{"type":"image","url":{"resource":"https://evil.example/wiki/File:a.jpg"}}]}"#,
            r#"{"relations":[{"type":"image","url":{"resource":"https://commons.wikimedia.org/wiki/File:a%2Fb.jpg"}}]}"#,
            r#"{"relations":[]}"#,
            r#"{}"#,
        ] {
            let v: serde_json::Value = serde_json::from_str(bad).unwrap();
            assert_eq!(commons_file_from_rels(&v), None, "{bad}");
            assert_eq!(wikidata_id_from_rels(&v), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn wikidata_leads_to_a_thumbnail_that_is_then_served_from_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{ID}"), 200, RELS_WIKIDATA)
                .route("/wiki/Special:EntityData/Q42.json", 200, ENTITY)
                .route_response(
                    "/wiki/Special:FilePath/Band%20live.jpg",
                    redirect("https://upload.wikimedia.org/thumb/x/320px-Band.jpg"),
                )
                .route_response("/thumb/x/320px-Band.jpg", HttpResponse::new(200, JPEG)),
        );
        let s = svc(&m, tmp.path());
        let got = s.picture(&ID.to_uppercase()).await.unwrap().unwrap();
        assert_eq!(
            (got.content_type, got.bytes.as_slice()),
            ("image/jpeg", JPEG)
        );
        let urls: Vec<String> = m.requests().iter().map(|r| r.url.to_string()).collect();
        assert_eq!(urls.len(), 4, "{urls:?}");
        assert!(urls[0].contains("inc=url-rels"));
        assert!(
            urls[2].contains("Special:FilePath/Band%20live.jpg?width=320"),
            "{}",
            urls[2]
        );
        for r in m.requests() {
            assert!(
                r.headers
                    .iter()
                    .any(|(n, v)| n.eq_ignore_ascii_case("user-agent")
                        && v.starts_with("Swiftly-Engine/"))
            );
        }
        // Again, also from a new instance: disk only.
        assert!(s.picture(ID).await.unwrap().is_some());
        assert!(svc(&m, tmp.path()).picture(ID).await.unwrap().is_some());
        assert_eq!(m.requests().len(), 4);
    }

    /// Commons answers a thumbnail request with a hop to `thumb.wikimedia.org`; that host must pass.
    #[tokio::test]
    async fn the_commons_redirect_chain_through_thumb_host_ends_in_a_picture() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{ID}"), 200, RELS_IMAGE)
                .route_response(
                    "/wiki/Special:FilePath/The%20Band%20%C3%A9.jpg",
                    redirect("https://commons.wikimedia.org/w/index.php?title=Special:Redirect/file/The_Band.jpg&width=320"),
                )
                .route_response(
                    "/w/index.php",
                    redirect("https://thumb.wikimedia.org/wikipedia/commons/thumb/8/85/The_Band.jpg/330px-The_Band.jpg?utm_source=commons.wikimedia.org"),
                )
                .route_response(
                    "/wikipedia/commons/thumb/8/85/The_Band.jpg/330px-The_Band.jpg",
                    HttpResponse::new(200, JPEG),
                ),
        );
        assert!(svc(&m, tmp.path()).picture(ID).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn an_image_link_skips_wikidata() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{ID}"), 200, RELS_IMAGE)
                .route_response(
                    "/wiki/Special:FilePath/The%20Band%20%C3%A9.jpg",
                    HttpResponse::new(200, JPEG),
                ),
        );
        assert!(svc(&m, tmp.path()).picture(ID).await.unwrap().is_some());
        assert_eq!(m.requests().len(), 2);
    }

    #[tokio::test]
    async fn no_links_means_no_picture_and_is_remembered_for_a_day() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(MockTransport::new().route(
            &format!("/ws/2/artist/{ID}"),
            200,
            r#"{"relations":[]}"#,
        ));
        let s = svc(&m, tmp.path());
        assert!(s.picture(ID).await.unwrap().is_none());
        assert!(s.picture(ID).await.unwrap().is_none());
        assert_eq!(m.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_failure_is_an_error_and_not_remembered() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(MockTransport::new().route(&format!("/ws/2/artist/{ID}"), 503, ""));
        let s = svc(&m, tmp.path());
        assert!(s.picture(ID).await.is_err());
        assert!(s.picture(ID).await.is_err());
        assert_eq!(m.requests().len(), 2);
        assert!(s.picture("not-an-id").await.is_err());
    }

    #[tokio::test]
    async fn a_redirect_to_a_foreign_host_and_a_non_picture_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{ID}"), 200, RELS_IMAGE)
                .route_response(
                    "/wiki/Special:FilePath/The%20Band%20%C3%A9.jpg",
                    redirect("https://evil.example/a.jpg"),
                ),
        );
        assert!(svc(&m, tmp.path()).picture(ID).await.is_err());
        assert_eq!(m.requests().len(), 2, "the foreign host was never asked");

        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{ID}"), 200, RELS_IMAGE)
                .route_response(
                    "/wiki/Special:FilePath/The%20Band%20%C3%A9.jpg",
                    HttpResponse::new(200, "<svg></svg>"),
                ),
        );
        assert!(svc(&m, tmp.path()).picture(ID).await.unwrap().is_none());
    }

    #[test]
    fn only_the_wikimedia_hosts_over_https() {
        let ok = |u: &str| host_allowed(&Url::parse(u).unwrap());
        assert!(ok("https://upload.wikimedia.org/a.jpg"));
        assert!(ok("https://thumb.wikimedia.org/a.jpg"));
        assert!(ok("https://commons.wikimedia.org/wiki/x"));
        assert!(ok(
            "https://www.wikidata.org/wiki/Special:EntityData/Q1.json"
        ));
        for bad in [
            "http://upload.wikimedia.org/a.jpg",
            "https://upload.wikimedia.org:8443/a.jpg",
            "https://u@upload.wikimedia.org/a.jpg",
            "https://upload.wikimedia.org.evil.example/a.jpg",
            "https://en.wikipedia.org/a",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }
}
