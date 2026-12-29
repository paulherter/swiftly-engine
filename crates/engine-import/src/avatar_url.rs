//! Avatars by URL (IMP-4, R3 1.6). The address comes from the OLD server's data, so it is not
//! trusted: it may only point at the server the admin typed (same host and port; the IMP-2
//! address rules apply) or at plex.tv / plex.direct, which must resolve to public addresses.
//! The answer is capped, must be an image, and is DECODED and re-encoded, so nothing of the
//! original file (metadata, trailing bytes, odd containers) is kept.

use std::io::Cursor;
use std::time::Duration;

use engine_domain::{EngineError, Result};
use engine_requests::net::{PinnedResolver, PublicResolver, parse_base_url};
use image::{DynamicImage, ImageFormat, ImageReader};
use reqwest::header::{HeaderMap, HeaderValue};
use swiftly_net::Url;

/// Largest picture taken from a server (R3: 2 MB).
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Longest edge of the stored picture.
pub const MAX_EDGE: u32 = 512;
/// Pixels we are willing to decode.
const MAX_PIXELS: u64 = 40_000_000;

/// Where pictures may come from, and the token for the old server (sent to it and nowhere else).
#[derive(Clone)]
pub struct UrlAvatars {
    source: Option<(String, u16)>,
    token: Option<String>,
}

impl std::fmt::Debug for UrlAvatars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UrlAvatars")
            .field("source", &self.source)
            .field("token", &self.token.as_ref().map(|_| "hidden"))
            .finish()
    }
}

fn err(m: &str) -> EngineError {
    EngineError::invalid("avatar", m)
}

impl UrlAvatars {
    /// `source_url` is the address of the server the admin typed (`None` = only plex.tv).
    pub fn new(source_url: Option<&str>, token: Option<&str>) -> UrlAvatars {
        let source = source_url
            .and_then(|u| Url::parse(u.trim()).ok())
            .and_then(|u| {
                Some((
                    u.host_str()?.to_ascii_lowercase(),
                    u.port_or_known_default()?,
                ))
            });
        UrlAvatars {
            source,
            token: token.map(str::to_owned),
        }
    }

    /// The re-encoded picture (JPEG, or PNG when it has transparency).
    pub fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let (url, own) = self.check(url)?;
        let token = if own { self.token.clone() } else { None };
        let raw = block_on(download(url, token, own))?;
        reencode(&raw)
    }

    /// The address rule. `true` in the answer = the admin's own server.
    fn check(&self, text: &str) -> Result<(Url, bool)> {
        let url = Url::parse(text.trim()).map_err(|_| err("not a valid address"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(err("not an allowed address"));
        }
        let host = url
            .host_str()
            .ok_or_else(|| err("no host"))?
            .to_ascii_lowercase();
        let port = url.port_or_known_default().unwrap_or(0);
        if self
            .source
            .as_ref()
            .is_some_and(|(h, p)| *h == host && *p == port)
        {
            // The IMP-2 rules for an admin-typed address (no link-local, metadata, ...).
            parse_base_url(&format!("{}://{}", url.scheme(), url.authority()))
                .map_err(|e| err(&format!("address refused: {e}")))?;
            return Ok((url, true));
        }
        let plex =
            host == "plex.tv" || host.ends_with(".plex.tv") || host.ends_with(".plex.direct");
        // A literal IP is never plex.tv: it would skip the name check and the resolver.
        if plex && host.parse::<std::net::IpAddr>().is_err() {
            return Ok((url, false));
        }
        Err(err(
            "the picture lies on a server that is not the one being imported: not fetched",
        ))
    }
}

async fn download(url: Url, token: Option<String>, own: bool) -> Result<Vec<u8>> {
    let mut headers = HeaderMap::new();
    if let Some(t) = token
        && let Ok(mut v) = HeaderValue::from_str(t.trim())
    {
        v.set_sensitive(true);
        headers.insert("x-emby-token", v.clone());
        headers.insert("x-plex-token", v);
    }
    let b = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .default_headers(headers)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20));
    let b = if own {
        b.dns_resolver(std::sync::Arc::new(PinnedResolver))
    } else {
        b.dns_resolver(std::sync::Arc::new(PublicResolver))
    };
    let client = b.build().map_err(|_| err("cannot start the connection"))?;
    let mut res = client
        .get(url)
        .send()
        .await
        .map_err(|e| err(&format!("not reachable: {}", e.without_url())))?;
    if !res.status().is_success() {
        return Err(err(&format!(
            "the server answered {}",
            res.status().as_u16()
        )));
    }
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.starts_with("image/") {
        return Err(err("the answer is not a picture"));
    }
    if res.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err(err("the picture is bigger than 2 MB"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| err("the answer broke off"))? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(err("the picture is bigger than 2 MB"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn block_on<T: Send>(fut: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| err("cannot start the reader"))?
                .block_on(fut)
        })
        .join()
        .unwrap_or_else(|_| Err(err("the reader stopped unexpectedly")))
    })
}

/// Decodes (with size limits) and writes a fresh file.
pub fn reencode(raw: &[u8]) -> Result<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|_| err("not a picture"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| err("not a usable picture"))?;
    if u64::from(img.width()) * u64::from(img.height()) > MAX_PIXELS {
        return Err(err("the picture is too large"));
    }
    let img = if img.width().max(img.height()) > MAX_EDGE {
        img.thumbnail(MAX_EDGE, MAX_EDGE)
    } else {
        img
    };
    let mut out = Cursor::new(Vec::new());
    if img.color().has_alpha() {
        DynamicImage::ImageRgba8(img.to_rgba8())
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|_| err("cannot write the picture"))?;
    } else {
        DynamicImage::ImageRgb8(img.to_rgb8())
            .write_to(&mut out, ImageFormat::Jpeg)
            .map_err(|_| err("cannot write the picture"))?;
    }
    Ok(out.into_inner())
}
