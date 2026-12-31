//! Images: decode guard, resize, blurhash and the disk cache (ARCHITECTURE.md 2.5, SECURITY.md 2.8).
//!
//! - Only JPEG, PNG, GIF and WebP are decoded; the format comes from the file's magic bytes, never
//!   from its name. SVG and everything else is refused ([`ImageError::Unsupported`]).
//! - The decode limit is 50 megapixels, checked from the header before any pixel is decoded;
//!   the input file may not exceed 64 MiB.
//! - Resizes run in `spawn_blocking` behind a semaphore of cores/2.
//! - The cache key is `blake3(path, mtime, w, h, fill, quality, format, CACHE_VERSION)`.
//! - What the key needs of an original is kept ([`known::Known`]): a finished copy is found without
//!   touching the original, which may lie on a disk that sleeps.

mod known;

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::{DynamicImage, ImageFormat, ImageReader};
use tokio::sync::Semaphore;

use known::{Facts, Known};

/// Widths the web (and the Player's image requests) really ask, by picture kind: tiles 320/480,
/// episode stills 320, cast 200, person page 320, next-episode card 600, backdrop colour probe 64,
/// hero backdrop 1280/1920 (`sharpWidth` steps; 2560 and up are rare and stay on demand).
pub const WARM_WIDTHS: &[(&str, &[u32])] = &[
    ("primary", &[320]),
    ("backdrop", &[64, 480, 1280, 1920]),
    ("thumb", &[600]),
];
/// Cast portraits are asked at 200 (cast rail) and 320 (person page).
pub const WARM_PERSON_WIDTHS: &[u32] = &[200, 320];

/// The warm-up makes sizes from this width on last. One of them costs as much as ten tiles, so every
/// list has its pictures long before the last large backdrop is done.
const WARM_LARGE: u32 = 1000;

/// The file in the cache folder that lists the sources whose warm-up sizes are all made.
const WARM_LEDGER: &str = "warm-done.tsv";

/// `path<TAB>tag<TAB>widths`: a changed picture or a changed width plan is a new key. Without a tag
/// `path<TAB>mtime_ns<TAB>len<TAB>widths`, read from the file.
fn ledger_key(t: &WarmTarget) -> Option<String> {
    let p = t.path.to_str()?;
    if p.contains(['\t', '\n']) {
        return None;
    }
    let widths: Vec<String> = t.widths.iter().map(u32::to_string).collect();
    let widths = widths.join(",");
    if !t.tag.is_empty() {
        return Some(format!("{p}\t{}\t{widths}", t.tag));
    }
    let m = fs::metadata(&t.path).ok()?;
    let mtime = m
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{p}\t{mtime}\t{}\t{widths}", m.len()))
}

fn load_ledger(path: &Path) -> std::collections::HashSet<String> {
    fs::read_to_string(path)
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// One source file and the widths to pre-render from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmTarget {
    pub path: PathBuf,
    /// As [`Request::tag`].
    pub tag: String,
    pub widths: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmOutcome {
    Made,
    Cached,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WarmReport {
    pub made: u64,
    pub cached: u64,
    pub failed: u64,
}

/// Part of every cache key; bump it when the output changes.
pub const CACHE_VERSION: u32 = 1;
/// Decode limit in pixels (SECURITY.md 2.8).
pub const MAX_PIXELS: u64 = 50_000_000;
/// Input file size limit.
pub const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
/// Largest output edge a client may ask for.
pub const MAX_EDGE: u32 = 4096;
/// A resize decodes at most this many pixels (the 50 MP limit still applies to `describe`).
pub const MAX_RESIZE_PIXELS: u64 = 25_000_000;
/// Default size of the resize cache (`cache_images_max_gb`, default 5).
pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024 * 1024;
/// A half-written file older than this is stale.
const STALE_TMP: Duration = Duration::from_secs(3600);

/// An edge value from a request, forced into 1..=4096 (SEC-35).
pub fn clamp_edge(v: u32) -> u32 {
    v.clamp(1, MAX_EDGE)
}

/// A quality value from a request, forced into 1..=100.
pub fn clamp_quality(v: u32) -> u8 {
    v.clamp(1, 100) as u8
}

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("unsupported image format")]
    Unsupported,
    #[error("image has more than 50 megapixels")]
    TooLarge,
    #[error("the image service is busy")]
    Busy,
    #[error("image file is too big")]
    FileTooBig,
    #[error("io: {0}")]
    Io(String),
    #[error("decode: {0}")]
    Decode(String),
    #[error("encode: {0}")]
    Encode(String),
}

impl From<std::io::Error> for ImageError {
    fn from(e: std::io::Error) -> Self {
        ImageError::Io(e.kind().to_string())
    }
}

/// What the client gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutFormat {
    Webp,
    /// PNG instead when the picture has see-through parts, unless the request is [`Request::strict`].
    Jpeg,
    Png,
}

impl OutFormat {
    pub const fn content_type(self) -> &'static str {
        match self {
            OutFormat::Webp => "image/webp",
            OutFormat::Jpeg => "image/jpeg",
            OutFormat::Png => "image/png",
        }
    }
    const fn ext(self) -> &'static str {
        match self {
            OutFormat::Webp => "webp",
            OutFormat::Jpeg => "jpg",
            OutFormat::Png => "png",
        }
    }
    /// The value of a `format` parameter in a URL; `None` for anything this server cannot write.
    pub fn from_param(v: &str) -> Option<OutFormat> {
        match v.trim().to_ascii_lowercase().as_str() {
            "webp" if cfg!(feature = "webp") => Some(OutFormat::Webp),
            "jpg" | "jpeg" => Some(OutFormat::Jpeg),
            "png" => Some(OutFormat::Png),
            _ => None,
        }
    }
    /// webp when the client accepts it and the build has libwebp, else JPEG.
    pub fn negotiate(accept: Option<&str>) -> OutFormat {
        let wants = accept.is_some_and(|a| a.contains("image/webp"));
        if wants && cfg!(feature = "webp") {
            OutFormat::Webp
        } else {
            OutFormat::Jpeg
        }
    }
}

/// One resize request (the Jellyfin query values).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub path: PathBuf,
    /// The version of the picture as the database has it; another one after the scan saw a change.
    /// Empty: not known, then the original is looked at every time.
    pub tag: String,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub fill_width: Option<u32>,
    pub fill_height: Option<u32>,
    /// 1..=100, default 80.
    pub quality: u8,
    pub format: OutFormat,
    /// The client named the format itself: JPEG stays JPEG, also for a see-through picture.
    pub strict: bool,
}

impl Request {
    pub fn new(path: PathBuf, format: OutFormat) -> Self {
        Request {
            path,
            tag: String::new(),
            max_width: None,
            max_height: None,
            fill_width: None,
            fill_height: None,
            quality: 80,
            format,
            strict: false,
        }
    }
}

/// A finished file in the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub path: PathBuf,
    pub content_type: &'static str,
    pub size: u64,
    /// The cache key, usable as ETag (without quotes).
    pub etag: String,
}

/// Size, blurhash and a dominant colour of an image file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub width: u32,
    pub height: u32,
    pub blurhash: String,
    /// 0xRRGGBB of the mean colour.
    pub dominant_rgb: u32,
}

/// The format by magic bytes. SVG and unknown data give `None`.
pub fn sniff(head: &[u8]) -> Option<ImageFormat> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageFormat::Png)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some(ImageFormat::WebP)
    } else {
        None
    }
}

/// The file extension for the bytes of an upload, judged by magic bytes only (never by a name
/// or content type the client sent). `None` for SVG, HTML and everything unknown.
pub fn upload_ext(bytes: &[u8]) -> Option<&'static str> {
    match sniff(bytes.get(..16).unwrap_or(bytes))? {
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Png => Some("png"),
        ImageFormat::Gif => Some("gif"),
        ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

/// Opens the file, checks size, format and pixel count from the header. Decodes nothing.
fn open_checked(
    path: &Path,
    max_pixels: u64,
) -> Result<(ImageReader<std::io::BufReader<fs::File>>, u32, u32), ImageError> {
    let f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len > MAX_INPUT_BYTES {
        return Err(ImageError::FileTooBig);
    }
    let mut head = [0u8; 16];
    let n = (&f).take(16).read(&mut head)?;
    let fmt = sniff(&head[..n]).ok_or(ImageError::Unsupported)?;
    let f = fs::File::open(path)?;
    let mut reader = ImageReader::with_format(std::io::BufReader::new(f), fmt);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_pixels * 4 + (64 << 20));
    reader.limits(limits);
    // `into_dimensions` consumes the reader, so read the header with a second one.
    let f2 = fs::File::open(path)?;
    let (w, h) = ImageReader::with_format(std::io::BufReader::new(f2), fmt)
        .into_dimensions()
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    if u64::from(w) * u64::from(h) > max_pixels {
        return Err(ImageError::TooLarge);
    }
    Ok((reader, w, h))
}

/// Whether the file can hold see-through parts at all, from its header (a palette PNG counts too).
fn has_alpha(path: &Path) -> bool {
    let Ok((reader, _, _)) = open_checked(path, MAX_RESIZE_PIXELS) else {
        return false;
    };
    reader
        .into_decoder()
        .is_ok_and(|d| image::ImageDecoder::color_type(&d).has_alpha())
}

/// What is written for a request: the format, and whether PNG takes its place when the picture
/// turns out to be see-through (JPEG would put a logo into a black box).
#[derive(Clone, Copy)]
struct Plan {
    fmt: OutFormat,
    keep_alpha: bool,
}

fn plan(req: &Request, alpha: bool) -> Plan {
    let fmt = match req.format {
        OutFormat::Webp if !cfg!(feature = "webp") => OutFormat::Jpeg,
        f => f,
    };
    Plan {
        fmt,
        keep_alpha: alpha && asks_alpha(req),
    }
}

/// Whether the plan depends on see-through parts.
fn asks_alpha(req: &Request) -> bool {
    let jpeg =
        req.format == OutFormat::Jpeg || (req.format == OutFormat::Webp && !cfg!(feature = "webp"));
    jpeg && !req.strict
}

/// Looks at the original: the guards, and what the cache key needs of it.
fn look(req: &Request) -> Result<Facts, ImageError> {
    let (_, w, h) = open_checked(&req.path, MAX_RESIZE_PIXELS)?;
    Ok(Facts {
        mtime_ns: mtime_ns(&req.path),
        w,
        h,
        alpha: asks_alpha(req).then(|| has_alpha(&req.path)),
    })
}

/// Target size, plan and key of a request for an original with these facts. `None`: the request asks
/// something the facts do not say.
fn placed(req: &Request, f: &Facts) -> Option<((u32, u32), Plan, String)> {
    let alpha = match f.alpha {
        Some(a) => a,
        None if asks_alpha(req) => return None,
        None => false,
    };
    let (plan, (tw, th)) = (plan(req, alpha), target_size(req, f.w, f.h));
    Some(((tw, th), plan, key_of(req, f.mtime_ns, tw, th, plan)))
}

/// Width and height from the header, after the guards.
pub fn dimensions(path: &Path) -> Result<(u32, u32), ImageError> {
    let (_, w, h) = open_checked(path, MAX_PIXELS)?;
    Ok((w, h))
}

/// The checks an original must pass before it is served as stored: magic bytes of a raster format
/// and at most 50 MP when the header can be read. SVG and unknown data are refused.
pub fn check_original(path: &Path) -> Result<(), ImageError> {
    match open_checked(path, MAX_PIXELS) {
        Ok(_) | Err(ImageError::Decode(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

fn decode(path: &Path, max_pixels: u64) -> Result<DynamicImage, ImageError> {
    let (reader, _, _) = open_checked(path, max_pixels)?;
    reader
        .decode()
        .map_err(|e| ImageError::Decode(e.to_string()))
}

/// Size, blurhash (from a 128 px decode) and mean colour.
pub fn describe(path: &Path) -> Result<Described, ImageError> {
    let img = decode(path, MAX_PIXELS)?;
    let (width, height) = (img.width(), img.height());
    let small = img.thumbnail(128, 128).to_rgba8();
    let (sw, sh) = small.dimensions();
    let (cx, cy) = if width >= height { (4, 3) } else { (3, 4) };
    let blurhash = blurhash::encode(cx, cy, sw, sh, small.as_raw())
        .map_err(|e| ImageError::Encode(e.to_string()))?;
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for px in small.pixels() {
        r += u64::from(px.0[0]);
        g += u64::from(px.0[1]);
        b += u64::from(px.0[2]);
        n += 1;
    }
    let n = n.max(1);
    let dominant_rgb = (((r / n) as u32) << 16) | (((g / n) as u32) << 8) | (b / n) as u32;
    Ok(Described {
        width,
        height,
        blurhash,
        dominant_rgb,
    })
}

fn mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// The cache key of a request (hex blake3). It is built from the EFFECTIVE target size, so requests
/// that end in the same file (`w=5000` and `w=99999`) share one cache entry (SEC-35).
pub fn cache_key(req: &Request) -> String {
    let (tw, th) = dimensions(&req.path).map_or((0, 0), |(w, h)| target_size(req, w, h));
    let alpha = asks_alpha(req) && has_alpha(&req.path);
    key_of(req, mtime_ns(&req.path), tw, th, plan(req, alpha))
}

fn key_of(req: &Request, mtime_ns: u128, tw: u32, th: u32, plan: Plan) -> String {
    let mut h = blake3::Hasher::new();
    h.update(req.path.as_os_str().as_encoded_bytes());
    h.update(&mtime_ns.to_le_bytes());
    h.update(&tw.to_le_bytes());
    h.update(&th.to_le_bytes());
    h.update(&[clamp_quality(u32::from(req.quality))]);
    // A name of its own: the JPEGs older versions made of see-through pictures are never found again,
    // and everything else in the cache stays valid.
    let ext = if plan.keep_alpha {
        "alpha"
    } else {
        req.format.ext()
    };
    h.update(ext.as_bytes());
    h.update(&CACHE_VERSION.to_le_bytes());
    h.finalize().to_hex().to_string()
}

fn target_size(req: &Request, w: u32, h: u32) -> (u32, u32) {
    let clamp = |v: Option<u32>| v.map(clamp_edge);
    let (mw, mh) = (clamp(req.max_width), clamp(req.max_height));
    // Fill sizes act as maxima in the Jellyfin API when only one side is given; we treat them the same.
    let (mw, mh) = (mw.or(clamp(req.fill_width)), mh.or(clamp(req.fill_height)));
    let mut scale = 1.0f64;
    if let Some(mw) = mw {
        scale = scale.min(f64::from(mw) / f64::from(w));
    }
    if let Some(mh) = mh {
        scale = scale.min(f64::from(mh) / f64::from(h));
    }
    if scale >= 1.0 {
        return (w, h);
    }
    (
        ((f64::from(w) * scale).round() as u32).max(1),
        ((f64::from(h) * scale).round() as u32).max(1),
    )
}

fn encode(img: &DynamicImage, fmt: OutFormat, quality: u8) -> Result<Vec<u8>, ImageError> {
    let q = quality.clamp(1, 100);
    match fmt {
        #[cfg(feature = "webp")]
        OutFormat::Webp => {
            let rgba = img.to_rgba8();
            let enc = webp::Encoder::from_rgba(rgba.as_raw(), rgba.width(), rgba.height());
            Ok(enc.encode(f32::from(q)).to_vec())
        }
        #[cfg(not(feature = "webp"))]
        OutFormat::Webp => encode(img, OutFormat::Jpeg, quality),
        OutFormat::Jpeg => {
            let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
            let mut out = Vec::new();
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q);
            rgb.write_with_encoder(enc)
                .map_err(|e| ImageError::Encode(e.to_string()))?;
            Ok(out)
        }
        OutFormat::Png => {
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::Png)
                .map_err(|e| ImageError::Encode(e.to_string()))?;
            Ok(out.into_inner())
        }
    }
}

fn see_through(img: &DynamicImage) -> bool {
    img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p.0[3] < 255)
}

/// EXIF orientation 2..=8 undone: mirror and rotate so the picture stands upright.
pub fn apply_orientation(img: DynamicImage, o: u8) -> DynamicImage {
    match o {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// The picture in exactly this size (Lanczos). The `image` crate has the same filter, about ten times
/// slower; it steps in for a kind of pixel the fast one does not know.
fn resize(img: &DynamicImage, w: u32, h: u32) -> DynamicImage {
    use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
    let mut out = DynamicImage::new(w, h, img.color());
    let how = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(false);
    if Resizer::new().resize(img, &mut out, &how).is_ok() {
        return out;
    }
    img.resize_exact(w, h, image::imageops::FilterType::Lanczos3)
}

/// A decoded picture, standing upright, and the version of the file it came from.
struct Source {
    img: DynamicImage,
    mtime_ns: u128,
    /// The EXIF orientation swapped width and height.
    turned: bool,
}

impl Source {
    fn read(path: &Path) -> Result<Source, ImageError> {
        // Before the pixels: a file that changes meanwhile counts as the older version.
        let mtime_ns = mtime_ns(path);
        let img = decode(path, MAX_RESIZE_PIXELS)?;
        // Upright like Jellyfin's SkiaEncoder: the EXIF orientation is applied before the resize.
        let orientation = engine_media::exif::read_photo(path).and_then(|x| x.orientation);
        let (img, turned) = match orientation {
            Some(o) if o > 1 => (apply_orientation(img, o), o >= 5),
            _ => (img, false),
        };
        Ok(Source {
            img,
            mtime_ns,
            turned,
        })
    }
}

/// Resizes, encodes and moves the result into the cache (atomic rename). `base` is the cache path
/// without its extension; returns the format written and its size.
fn make_file(
    req: &Request,
    src: &Source,
    (tw, th): (u32, u32),
    plan: Plan,
    base: &Path,
) -> Result<(OutFormat, u64), ImageError> {
    let (tw, th) = if src.turned { (th, tw) } else { (tw, th) };
    let smaller;
    let img = if (tw, th) == (src.img.width(), src.img.height()) {
        &src.img
    } else {
        smaller = resize(&src.img, tw, th);
        &smaller
    };
    let fmt = if plan.keep_alpha && see_through(img) {
        OutFormat::Png
    } else {
        plan.fmt
    };
    let bytes = encode(img, fmt, req.quality)?;
    let out = &base.with_extension(fmt.ext());
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension(format!("{}.tmp", unique()));
    fs::write(&tmp, &bytes)?;
    if let Err(e) = fs::rename(&tmp, out) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok((fmt, bytes.len() as u64))
}

/// Resizes images behind a semaphore and keeps the results in a disk cache.
#[derive(Clone)]
pub struct ImageService {
    cache_dir: PathBuf,
    sem: Arc<Semaphore>,
    wait: Duration,
    max_bytes: u64,
    /// Bytes in the cache, `u64::MAX` = not counted yet.
    total: Arc<AtomicU64>,
    renders: Arc<AtomicU64>,
    looks: Arc<AtomicU64>,
    known: Arc<Known>,
    inflight: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl ImageService {
    /// `permits` = parallel resizes; use [`default_permits`].
    pub fn new(cache_dir: impl Into<PathBuf>, permits: usize) -> Self {
        let cache_dir = cache_dir.into();
        ImageService {
            known: Arc::new(Known::new(&cache_dir)),
            looks: Arc::new(AtomicU64::new(0)),
            cache_dir,
            sem: Arc::new(Semaphore::new(permits.max(1))),
            wait: Duration::from_secs(5),
            max_bytes: DEFAULT_MAX_BYTES,
            total: Arc::new(AtomicU64::new(u64::MAX)),
            renders: Arc::new(AtomicU64::new(0)),
            inflight: Arc::default(),
        }
    }

    /// How long a request waits for a free resize slot before [`ImageError::Busy`] (default 5 s).
    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// The cache limit (`cache_images_max_gb` * 1 GiB; default 5 GiB).
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn permits_available(&self) -> usize {
        self.sem.available_permits()
    }

    /// How many files were really made (not served from the cache).
    pub fn renders_done(&self) -> u64 {
        self.renders.load(Ordering::SeqCst)
    }

    /// How often an original was opened.
    pub fn originals_opened(&self) -> u64 {
        self.looks.load(Ordering::SeqCst)
    }

    /// Whether this version of a picture was rendered before, so its file need not be looked at to
    /// know that it is there.
    pub fn knows(&self, path: &Path, tag: &str) -> bool {
        self.known.get(path, tag).is_some()
    }

    /// The finished copy for `req`, when there is one. The original is not touched.
    pub fn recall(&self, req: &Request) -> Option<Rendered> {
        let facts = self.known.get(&req.path, &req.tag)?;
        let (_, plan, key) = placed(req, &facts)?;
        let hit = cached(&self.cache_base(&key), plan)?;
        Some(self.rendered(key, hit))
    }

    fn rendered(&self, key: String, (fmt, size): (OutFormat, u64)) -> Rendered {
        Rendered {
            path: self.cache_base(&key).with_extension(fmt.ext()),
            content_type: fmt.content_type(),
            size,
            etag: key,
        }
    }

    fn look(&self, req: &Request) -> Result<Facts, ImageError> {
        self.looks.fetch_add(1, Ordering::SeqCst);
        look(req)
    }

    #[doc(hidden)]
    #[allow(clippy::expect_used)]
    pub async fn hold_permit_for_test(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.sem)
            .acquire_owned()
            .await
            .expect("open semaphore")
    }

    /// Where the file of a key lies, without its extension.
    fn cache_base(&self, key: &str) -> PathBuf {
        self.cache_dir.join(&key[0..2]).join(&key[2..4]).join(key)
    }

    /// The resized file; made on first use, once per key even under parallel requests.
    pub async fn render(&self, req: Request) -> Result<Rendered, ImageError> {
        // The header check (format, 25 MP) comes before anything is cached or queued.
        let (this, r2) = (self.clone(), req.clone());
        let looked = tokio::task::spawn_blocking(move || {
            if let Some(hit) = this.recall(&r2) {
                return Ok(Err(hit));
            }
            this.look(&r2).map(Ok)
        })
        .await
        .map_err(|e| ImageError::Io(e.to_string()))??;
        let facts = match looked {
            Ok(facts) => facts,
            Err(hit) => return Ok(hit),
        };
        let (size, plan, key) =
            placed(&req, &facts).ok_or_else(|| ImageError::Io("no facts".into()))?;
        let base = self.cache_base(&key);
        if let Some(hit) = cached(&base, plan) {
            self.learn(req, facts).await;
            return Ok(self.rendered(key, hit));
        }
        let flight = {
            let mut m = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(m.entry(key.clone()).or_default())
        };
        let _one = flight.lock().await;
        let result = self.render_locked(req.clone(), size, plan, base).await;
        self.inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        let hit = result?;
        self.learn(req, facts).await;
        Ok(self.rendered(key, hit))
    }

    /// Notes the facts of an original whose copy is there now.
    async fn learn(&self, req: Request, facts: Facts) {
        let known = Arc::clone(&self.known);
        let _ = tokio::task::spawn_blocking(move || known.put(&req.path, &req.tag, facts)).await;
    }

    async fn render_locked(
        &self,
        req: Request,
        (tw, th): (u32, u32),
        plan: Plan,
        base: PathBuf,
    ) -> Result<(OutFormat, u64), ImageError> {
        if let Some(hit) = cached(&base, plan) {
            return Ok(hit); // another request made it while we waited
        }
        let _permit = tokio::time::timeout(self.wait, self.sem.acquire())
            .await
            .map_err(|_| ImageError::Busy)?
            .map_err(|_| ImageError::Io("closed".into()))?;
        let base2 = base.clone();
        let (fmt, size) = tokio::task::spawn_blocking(move || {
            make_file(&req, &Source::read(&req.path)?, (tw, th), plan, &base2)
        })
        .await
        .map_err(|e| ImageError::Io(e.to_string()))??;
        self.renders.fetch_add(1, Ordering::SeqCst);
        self.account(size, &base.with_extension(fmt.ext())).await;
        Ok((fmt, size))
    }

    /// Counts the new file and trims the cache when it is over the limit (never the new file).
    async fn account(&self, size: u64, keep: &Path) {
        let this = self.clone();
        let keep = keep.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || this.account_sync(size, &keep)).await;
    }

    fn account_sync(&self, size: u64, keep: &Path) {
        let known = self.total.load(Ordering::SeqCst);
        let now = if known == u64::MAX {
            self.cache_size()
        } else {
            known.saturating_add(size)
        };
        self.total.store(now, Ordering::SeqCst);
        if now > self.max_bytes {
            self.evict_keeping(self.max_bytes, Some(keep));
        }
    }

    /// Makes the picture for `req` now, on the calling thread, unless it is cached already.
    /// For the background warm-up: it takes no resize slot and never waits, so call it from a
    /// low-priority thread of its own (never from request code). Errors are the picture's own
    /// (broken file, too big); the caller skips it.
    pub fn warm_one(&self, req: &Request) -> Result<WarmOutcome, ImageError> {
        self.warm_from(req, &mut None)
    }

    /// [`Self::warm_one`] that keeps the decoded picture in `src` for the next size of the same file.
    fn warm_from(
        &self,
        req: &Request,
        src: &mut Option<Source>,
    ) -> Result<WarmOutcome, ImageError> {
        if self.recall(req).is_some() {
            return Ok(WarmOutcome::Cached);
        }
        let facts = self.look(req)?;
        let (target, plan, key) =
            placed(req, &facts).ok_or_else(|| ImageError::Io("no facts".into()))?;
        let base = self.cache_base(&key);
        if cached(&base, plan).is_some() {
            self.known.put(&req.path, &req.tag, facts);
            return Ok(WarmOutcome::Cached);
        }
        let now = mtime_ns(&req.path);
        let src = match src.take().filter(|s| s.mtime_ns == now) {
            Some(s) => src.insert(s),
            None => src.insert(Source::read(&req.path)?),
        };
        let (fmt, size) = make_file(req, src, target, plan, &base)?;
        self.known.put(&req.path, &req.tag, facts);
        self.renders.fetch_add(1, Ordering::SeqCst);
        self.account_sync(size, &base.with_extension(fmt.ext()));
        Ok(WarmOutcome::Made)
    }

    /// Warms every target in order: for each width the web asks (see [`WARM_WIDTHS`]) a webp at
    /// quality 80, the request the browser sends. First the small sizes of every target, then the
    /// large ones ([`WARM_LARGE`]). One picture at a time. `pause` is asked before
    /// each picture and may block while somebody plays; it returns false to stop the run.
    pub fn warm(&self, targets: &[WarmTarget], pause: &dyn Fn() -> bool) -> WarmReport {
        use std::io::Write;
        let mut rep = WarmReport::default();
        // Sources whose sizes were all made by an earlier run (this one or before a restart) are
        // not opened again: the header read of every picture used to cost seconds of CPU per start.
        let ledger_path = self.cache_dir.join(WARM_LEDGER);
        let mut done = load_ledger(&ledger_path);
        let mut broken = std::collections::HashSet::new();
        for large in [false, true] {
            for (n, t) in targets.iter().enumerate() {
                let is_now = |w: &&u32| (**w >= WARM_LARGE) == large;
                let count = t.widths.iter().filter(is_now).count();
                if count == 0 {
                    continue;
                }
                let key = ledger_key(t);
                if key.as_ref().is_some_and(|k| done.contains(k)) {
                    rep.cached += count as u64;
                    continue;
                }
                let mut src = None;
                for &mw in t.widths.iter().filter(is_now) {
                    if !pause() {
                        return rep;
                    }
                    let mut req = Request::new(t.path.clone(), OutFormat::Webp);
                    req.tag.clone_from(&t.tag);
                    req.max_width = Some(mw);
                    match self.warm_from(&req, &mut src) {
                        Ok(WarmOutcome::Made) => rep.made += 1,
                        Ok(WarmOutcome::Cached) => rep.cached += 1,
                        Err(_) => {
                            rep.failed += 1;
                            broken.insert(n);
                        }
                    }
                }
                let more = !large && count < t.widths.len();
                if !more
                    && !broken.contains(&n)
                    && let Some(k) = key
                    && done.insert(k.clone())
                    && let Ok(mut f) = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&ledger_path)
                {
                    let _ = writeln!(f, "{k}");
                }
            }
        }
        rep
    }

    fn cache_size(&self) -> u64 {
        let mut files = Vec::new();
        collect(&self.cache_dir, &mut files, 0);
        files.iter().map(|f| f.1).sum()
    }

    /// Deletes the oldest cache files until the cache is below `max_bytes`; returns the bytes freed.
    pub fn evict(&self, max_bytes: u64) -> u64 {
        self.evict_keeping(max_bytes, None)
    }

    fn evict_keeping(&self, max_bytes: u64, keep: Option<&Path>) -> u64 {
        let mut files = Vec::new();
        collect(&self.cache_dir, &mut files, 0);
        let total: u64 = files.iter().map(|f| f.1).sum();
        let (mut freed, mut left) = (0, total);
        if total > max_bytes {
            files.sort_by_key(|f| f.2);
            for (p, size, _) in files {
                if left <= max_bytes {
                    break;
                }
                if keep.is_some_and(|k| k == p) {
                    continue;
                }
                if fs::remove_file(&p).is_ok() {
                    freed += size;
                    left -= size;
                }
            }
        }
        self.total.store(left, Ordering::SeqCst);
        freed
    }

    /// The server's hook: removes stale half-written files and trims the cache to its limit.
    /// Call it every 10 minutes (see [`ImageService::spawn_maintenance`]).
    pub fn maintain(&self) {
        let mut tmp = Vec::new();
        collect_tmp(&self.cache_dir, &mut tmp, 0);
        let now = SystemTime::now();
        for (p, modified) in tmp {
            if now
                .duration_since(modified)
                .is_ok_and(|age| age > STALE_TMP)
            {
                let _ = fs::remove_file(p);
            }
        }
        self.evict_keeping(self.max_bytes, None);
    }

    /// Runs [`ImageService::maintain`] on a timer (the server uses 10 minutes).
    pub fn spawn_maintenance(&self, every: Duration) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(every);
            loop {
                t.tick().await;
                let s = this.clone();
                let _ = tokio::task::spawn_blocking(move || s.maintain()).await;
            }
        })
    }
}

/// The finished file of a cache entry, if there is one: its format and size.
fn cached(base: &Path, plan: Plan) -> Option<(OutFormat, u64)> {
    let size = |f: OutFormat| {
        fs::metadata(base.with_extension(f.ext()))
            .ok()
            .map(|m| (f, m.len()))
    };
    let png = plan.keep_alpha.then(|| size(OutFormat::Png)).flatten();
    png.or_else(|| size(plan.fmt))
}

/// A random-looking name part for temp files.
fn unique() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut h = blake3::Hasher::new();
    h.update(&nanos.to_le_bytes());
    h.update(&N.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    h.finalize().to_hex().chars().take(16).collect()
}

fn collect_tmp(dir: &Path, out: &mut Vec<(PathBuf, SystemTime)>, depth: u8) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.metadata() {
            Ok(m) if m.is_dir() => collect_tmp(&p, out, depth + 1),
            Ok(m) if p.extension().is_some_and(|x| x == "tmp") => {
                out.push((p, m.modified().unwrap_or_else(|_| SystemTime::now())));
            }
            _ => {}
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>, depth: u8) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.metadata() {
            Ok(m) if m.is_dir() => collect(&p, out, depth + 1),
            Ok(m)
                if p.extension()
                    .is_some_and(|x| x == "webp" || x == "jpg" || x == "png") =>
            {
                out.push((p, m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
            _ => {}
        }
    }
}

/// Parallel resizes: half the cores, at least one.
pub fn default_permits() -> usize {
    (std::thread::available_parallelism().map_or(2, usize::from) / 2).max(1)
}

#[cfg(test)]
mod tests;
