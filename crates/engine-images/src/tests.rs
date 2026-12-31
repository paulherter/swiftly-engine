//! IMG-02..IMG-08.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A PNG header (IHDR with a valid CRC) that claims `w` x `h` pixels, with no pixel data behind it.
fn bomb_png(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    b.extend_from_slice(&ihdr);
    b.extend_from_slice(&crc32(&ihdr).to_be_bytes());
    // an empty IDAT chunk, so a decoder finds the end of the header
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(b"IDAT");
    b.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
    b
}

fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
    let p = dir.join(name);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    img.save(&p).unwrap();
    p
}

#[test]
fn img02_cache_key_changes_with_every_input() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 8, 8);
    let base = Request::new(p.clone(), OutFormat::Jpeg);
    let k = cache_key(&base);
    assert_eq!(k, cache_key(&base));
    let mut r = base.clone();
    r.max_width = Some(4);
    assert_ne!(k, cache_key(&r));
    let mut r = base.clone();
    r.quality = 50;
    assert_ne!(k, cache_key(&r));
    let mut r = base.clone();
    r.format = OutFormat::Webp;
    assert_ne!(k, cache_key(&r));
    let mut r = base.clone();
    r.fill_height = Some(3);
    assert_ne!(k, cache_key(&r));
    let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000))
        .unwrap();
    assert_ne!(k, cache_key(&base));
}

#[test]
fn img03_bomb_is_refused_from_the_header() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("bomb.png");
    fs::write(&p, bomb_png(10_000, 10_000)).unwrap();
    assert!(matches!(dimensions(&p), Err(ImageError::TooLarge)));
    assert!(matches!(describe(&p), Err(ImageError::TooLarge)));
}

#[tokio::test(flavor = "multi_thread")]
async fn img03b_render_refuses_bomb() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("bomb.png");
    fs::write(&p, bomb_png(10_000, 10_000)).unwrap();
    let svc = ImageService::new(d.path().join("cache"), 1);
    let r = svc.render(Request::new(p, OutFormat::Jpeg)).await;
    assert!(matches!(r, Err(ImageError::TooLarge)));
}

#[test]
fn img04_permits_are_half_the_cores() {
    let n = std::thread::available_parallelism().map_or(2, usize::from);
    assert_eq!(default_permits(), (n / 2).max(1));
    let svc = ImageService::new("/nonexistent-cache", 2);
    assert_eq!(svc.permits_available(), 2);
}

#[test]
fn img05_svg_and_unknown_are_refused() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("evil.png"); // named png, content svg
    fs::write(
        &p,
        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>",
    )
    .unwrap();
    assert!(matches!(dimensions(&p), Err(ImageError::Unsupported)));
    assert!(sniff(b"<?xml version=\"1.0\"?><svg").is_none());
}

#[test]
fn img06_unsupported_format_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("c.jpg");
    fs::write(&p, b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf").unwrap(); // AVIF
    assert!(matches!(dimensions(&p), Err(ImageError::Unsupported)));
}

#[test]
fn img07_blurhash_is_stable() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 64, 96);
    let a = describe(&p).unwrap();
    let b = describe(&p).unwrap();
    assert_eq!(a, b);
    assert_eq!((a.width, a.height), (64, 96));
    assert!(a.blurhash.len() >= 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn img08_render_resizes_caches_and_evicts() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 400, 600);
    let svc = ImageService::new(d.path().join("cache"), 2);
    let mut req = Request::new(p.clone(), OutFormat::Jpeg);
    req.max_height = Some(150);
    let r = svc.render(req.clone()).await.unwrap();
    assert_eq!(r.content_type, "image/jpeg");
    assert_eq!(dimensions(&r.path).unwrap(), (100, 150));
    let again = svc.render(req).await.unwrap();
    assert_eq!(r, again);
    // never upscales
    let mut big = Request::new(p, OutFormat::Jpeg);
    big.max_width = Some(4000);
    let r2 = svc.render(big).await.unwrap();
    assert_eq!(dimensions(&r2.path).unwrap(), (400, 600));
    let freed = svc.evict(1);
    assert!(freed > 0);
}

#[test]
fn img08b_webp_negotiation() {
    assert_eq!(OutFormat::negotiate(None), OutFormat::Jpeg);
    assert_eq!(
        OutFormat::negotiate(Some("image/avif,image/png")),
        OutFormat::Jpeg
    );
    if cfg!(feature = "webp") {
        assert_eq!(
            OutFormat::negotiate(Some("image/webp,*/*")),
            OutFormat::Webp
        );
    }
}

// ---- audit round: SEC-35/36, single flight, busy, eviction

#[tokio::test(flavor = "multi_thread")]
async fn sec35_oversize_requests_share_one_cache_file() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 400, 600);
    let svc = ImageService::new(d.path().join("cache"), 2);
    let mut a = Request::new(p.clone(), OutFormat::Jpeg);
    a.max_width = Some(5000);
    let mut b = a.clone();
    b.max_width = Some(99_999);
    let (ra, rb) = (svc.render(a).await.unwrap(), svc.render(b).await.unwrap());
    assert_eq!(ra.path, rb.path);
    // no resize at all gives the same effective size too
    let c = Request::new(p, OutFormat::Jpeg);
    assert_eq!(svc.render(c).await.unwrap().path, ra.path);
}

#[test]
fn sec35_params_are_clamped() {
    assert_eq!(clamp_edge(0), 1);
    assert_eq!(clamp_edge(99_999), MAX_EDGE);
    assert_eq!(clamp_edge(300), 300);
    assert_eq!(clamp_quality(0), 1);
    assert_eq!(clamp_quality(250), 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn resize_decode_cap_is_25_megapixels() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("big.png");
    fs::write(&p, bomb_png(6000, 5000)).unwrap(); // 30 MP: fine to describe, too big to resize
    let svc = ImageService::new(d.path().join("cache"), 1);
    assert!(matches!(
        svc.render(Request::new(p, OutFormat::Jpeg)).await,
        Err(ImageError::TooLarge)
    ));
}

#[test]
fn sec36_huge_header_is_refused_without_decoding() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("huge.png");
    fs::write(&p, bomb_png(60_000, 60_000)).unwrap();
    let t = std::time::Instant::now();
    assert!(matches!(dimensions(&p), Err(ImageError::TooLarge)));
    assert!(matches!(check_original(&p), Err(ImageError::TooLarge)));
    assert!(t.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn originals_are_checked_before_serving() {
    let d = tempfile::tempdir().unwrap();
    let svg = d.path().join("a.jpg");
    fs::write(&svg, b"<svg/>").unwrap();
    assert!(matches!(check_original(&svg), Err(ImageError::Unsupported)));
    let ok = png(d.path(), "ok.png", 4, 4);
    assert!(check_original(&ok).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn same_key_is_rendered_once_and_leaves_no_tmp_files() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 300, 300);
    let svc = ImageService::new(d.path().join("cache"), 4);
    let mut req = Request::new(p, OutFormat::Jpeg);
    req.max_width = Some(100);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (s, r) = (svc.clone(), req.clone());
        tasks.push(tokio::spawn(async move { s.render(r).await.unwrap() }));
    }
    let mut first = None;
    for t in tasks {
        let r = t.await.unwrap();
        assert_eq!(*first.get_or_insert(r.clone()), r);
    }
    assert_eq!(svc.renders_done(), 1);
    let mut files = Vec::new();
    collect(&d.path().join("cache"), &mut files, 0);
    assert_eq!(files.len(), 1);
    assert!(
        files
            .iter()
            .all(|f| f.0.extension().is_some_and(|e| e == "jpg"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_service_answers_busy_after_the_wait() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 50, 50);
    let svc = ImageService::new(d.path().join("cache"), 1)
        .with_wait(std::time::Duration::from_millis(50));
    let _held = svc.hold_permit_for_test().await;
    let r = svc.render(Request::new(p, OutFormat::Jpeg)).await;
    assert!(matches!(r, Err(ImageError::Busy)));
}

#[tokio::test(flavor = "multi_thread")]
async fn cache_is_trimmed_after_render_and_stale_tmp_is_removed() {
    let d = tempfile::tempdir().unwrap();
    let a = png(d.path(), "a.png", 200, 200);
    let b = png(d.path(), "b.png", 210, 210);
    let svc = ImageService::new(d.path().join("cache"), 2).with_max_bytes(1);
    let ra = svc.render(Request::new(a, OutFormat::Jpeg)).await.unwrap();
    let rb = svc.render(Request::new(b, OutFormat::Jpeg)).await.unwrap();
    assert!(!ra.path.exists(), "older file evicted");
    assert!(rb.path.exists(), "the file just rendered is kept");
    let stale = d.path().join("cache").join("00").join("x.tmp");
    fs::create_dir_all(stale.parent().unwrap()).unwrap();
    fs::write(&stale, b"half").unwrap();
    let f = fs::OpenOptions::new().write(true).open(&stale).unwrap();
    f.set_modified(SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    svc.maintain();
    assert!(!stale.exists());
}

#[test]
fn warm_makes_each_width_once_and_a_later_request_is_a_cache_hit() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "poster.png", 800, 600);
    let svc = ImageService::new(d.path().join("cache"), 1);
    let targets = [
        WarmTarget {
            path: src.clone(),
            tag: String::new(),
            widths: vec![320, 64],
        },
        WarmTarget {
            path: d.path().join("gone.png"),
            tag: String::new(),
            widths: vec![320],
        },
    ];
    let first = svc.warm(&targets, &|| true);
    assert_eq!(
        first,
        WarmReport {
            made: 2,
            cached: 0,
            failed: 1
        }
    );
    assert_eq!(svc.renders_done(), 2);
    let again = svc.warm(&targets, &|| true);
    assert_eq!((again.made, again.cached), (0, 2), "skips what is cached");
    // The browser's request (webp, maxWidth, quality 80) finds the warmed file.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut req = Request::new(src, OutFormat::Webp);
    req.max_width = Some(320);
    let done = rt.block_on(svc.render(req)).unwrap();
    assert_eq!(svc.renders_done(), 2, "no new render for a warmed width");
    assert!(done.path.exists());
}

#[test]
fn a_restart_does_not_walk_sources_that_were_warmed_before() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "poster.png", 800, 600);
    let cache = d.path().join("cache");
    let targets = [WarmTarget {
        path: src.clone(),
        tag: String::new(),
        widths: vec![320, 64],
    }];
    let first = ImageService::new(&cache, 1).warm(&targets, &|| true);
    assert_eq!(first.made, 2);
    // A new service = a restart. The pause hook is asked before every picture it opens, so a
    // run that never asks opened nothing.
    let asked = std::cell::Cell::new(0);
    let again = ImageService::new(&cache, 1).warm(&targets, &|| {
        asked.set(asked.get() + 1);
        true
    });
    assert_eq!((again.made, again.cached, again.failed), (0, 2, 0));
    assert_eq!(asked.get(), 0, "the ledger skipped the source");
    // A changed source (new size) is a new key and is warmed again.
    let bigger = png(d.path(), "poster.png", 900, 700);
    assert_eq!(bigger, src);
    let changed = ImageService::new(&cache, 1).warm(&targets, &|| true);
    assert_eq!(changed.made, 2, "a changed file is made again");
}

#[test]
fn warm_stops_when_the_pause_hook_says_stop() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "a.png", 500, 500);
    let svc = ImageService::new(d.path().join("cache"), 1);
    let calls = std::cell::Cell::new(0);
    let targets = [WarmTarget {
        path: src,
        tag: String::new(),
        widths: vec![100, 200, 300],
    }];
    let rep = svc.warm(&targets, &|| {
        calls.set(calls.get() + 1);
        calls.get() <= 1
    });
    assert_eq!(rep.made, 1, "stopped before the second width");
}

#[test]
fn warm_makes_the_small_sizes_of_every_picture_before_the_first_large_one() {
    let d = tempfile::tempdir().unwrap();
    let wide = png(d.path(), "backdrop.png", 1400, 700);
    let poster = png(d.path(), "poster.png", 400, 600);
    let svc = ImageService::new(d.path().join("cache"), 1);
    let targets = [
        WarmTarget {
            path: wide,
            tag: String::new(),
            widths: vec![64, 480, 1280],
        },
        WarmTarget {
            path: poster.clone(),
            tag: String::new(),
            widths: vec![320],
        },
    ];
    let calls = std::cell::Cell::new(0);
    let rep = svc.warm(&targets, &|| {
        calls.set(calls.get() + 1);
        calls.get() <= 3
    });
    assert_eq!(rep.made, 3);
    let mut req = Request::new(poster, OutFormat::Webp);
    req.max_width = Some(320);
    assert_eq!(
        svc.warm_one(&req).unwrap(),
        WarmOutcome::Cached,
        "the tile of the last title does not wait for the large picture of the first"
    );
    // The next run makes the rest and nothing twice.
    let rest = svc.warm(&targets, &|| true);
    assert_eq!((rest.made, rest.cached, rest.failed), (1, 3, 0));
    let again = svc.warm(&targets, &|| panic!("nothing is left"));
    assert_eq!((again.made, again.cached), (0, 4));
}

#[test]
fn warm_reads_a_picture_once_for_all_its_small_sizes() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "poster.png", 500, 500);
    let whole = fs::read(&src).unwrap();
    let modified = fs::metadata(&src).unwrap().modified().unwrap();
    let svc = ImageService::new(d.path().join("cache"), 1);
    let calls = std::cell::Cell::new(0);
    let rep = svc.warm(
        &[WarmTarget {
            path: src.clone(),
            tag: String::new(),
            widths: vec![64, 200, 320],
        }],
        &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                // Same length, same time, same header, no picture: reading it again would fail.
                let mut broken = whole.clone();
                broken[60..].fill(0);
                fs::write(&src, broken).unwrap();
                let f = fs::File::options().write(true).open(&src).unwrap();
                f.set_modified(modified).unwrap();
            }
            true
        },
    );
    assert_eq!((rep.made, rep.failed), (3, 0));
}

#[test]
fn a_picture_that_changes_while_it_is_warmed_is_read_again() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "poster.png", 500, 500);
    let svc = ImageService::new(d.path().join("cache"), 1);
    let calls = std::cell::Cell::new(0);
    svc.warm(
        &[WarmTarget {
            path: src.clone(),
            tag: String::new(),
            widths: vec![64, 320],
        }],
        &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                image::RgbImage::from_pixel(500, 500, image::Rgb([250, 0, 0]))
                    .save(&src)
                    .unwrap();
                let f = fs::File::options().write(true).open(&src).unwrap();
                f.set_modified(SystemTime::now() + Duration::from_secs(5))
                    .unwrap();
            }
            true
        },
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut req = Request::new(src, OutFormat::Webp);
    req.max_width = Some(320);
    let done = rt.block_on(svc.render(req)).unwrap();
    let px = image::open(&done.path).unwrap().to_rgb8();
    assert!(px.get_pixel(160, 160).0[0] > 230, "the new picture");
}

/// The fast resize is the same filter: nobody can see a difference to the one of the `image` crate.
#[test]
fn smaller_pictures_look_as_before() {
    let detail = |x: u32, y: u32| {
        let v = f64::from(x * x + y * y) / 900.0;
        ((v.sin() * 0.5 + 0.5) * 255.0) as u8
    };
    let rgb = DynamicImage::ImageRgb8(image::RgbImage::from_fn(600, 400, |x, y| {
        image::Rgb([detail(x, y), (x / 3) as u8, detail(y, x / 2)])
    }));
    let rgba = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(600, 400, |x, y| {
        image::Rgba([detail(x, y), (y / 2) as u8, 90, (x / 3) as u8])
    }));
    let gray = DynamicImage::ImageLuma8(image::GrayImage::from_fn(600, 400, |x, y| {
        image::Luma([detail(x, y)])
    }));
    for img in [rgb, rgba, gray] {
        for (w, h) in [(480, 320), (320, 213), (64, 43)] {
            let new = resize(&img, w, h);
            let old = img.resize_exact(w, h, image::imageops::FilterType::Lanczos3);
            assert_eq!((new.width(), new.height()), (w, h));
            assert_eq!(new.color(), old.color());
            let (new, old) = (new.to_rgba8(), old.to_rgba8());
            let sum: f64 = new
                .as_raw()
                .iter()
                .zip(old.as_raw())
                .map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2))
                .sum();
            let psnr = 10.0 * (65025.0 / (sum / new.as_raw().len() as f64).max(1e-9)).log10();
            assert!(psnr > 45.0, "{:?} {w}x{h}: {psnr:.1} dB", img.color());
        }
    }
}

/// Orientation 6 (a phone held upright) turns a 4x2 picture into a 2x4 one; 3 keeps the size.
#[test]
fn exif_orientation_is_applied() {
    let img = || DynamicImage::new_rgb8(4, 2);
    let rotated = apply_orientation(img(), 6);
    assert_eq!((rotated.width(), rotated.height()), (2, 4));
    let rotated = apply_orientation(img(), 8);
    assert_eq!((rotated.width(), rotated.height()), (2, 4));
    let flipped = apply_orientation(img(), 3);
    assert_eq!((flipped.width(), flipped.height()), (4, 2));
    let same = apply_orientation(img(), 1);
    assert_eq!((same.width(), same.height()), (4, 2));
}

// ---- see-through pictures

fn rgba(dir: &Path, name: &str, corner: u8) -> PathBuf {
    let p = dir.join(name);
    let img = image::RgbaImage::from_fn(40, 40, |x, _| {
        image::Rgba([9, 9, 9, if x < 20 { corner } else { 255 }])
    });
    img.save(&p).unwrap();
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn a_black_box_left_in_the_cache_by_an_older_version_is_not_served() {
    let d = tempfile::tempdir().unwrap();
    let svc = ImageService::new(d.path().join("cache"), 2);
    let mut req = Request::new(rgba(d.path(), "logo.png", 0), OutFormat::Jpeg);
    req.max_width = Some(20);
    // What rc.1.160 left behind for this very request.
    let old = key_of(
        &req,
        mtime_ns(&req.path),
        20,
        20,
        Plan {
            fmt: OutFormat::Jpeg,
            keep_alpha: false,
        },
    );
    let left = svc.cache_base(&old).with_extension("jpg");
    fs::create_dir_all(left.parent().unwrap()).unwrap();
    fs::write(&left, b"black box").unwrap();
    let r = svc.render(req.clone()).await.unwrap();
    assert_eq!(r.content_type, "image/png");
    assert_ne!(r.path, left);
    // Made once, then found again; and it counts when the cache is trimmed.
    let again = svc.render(req).await.unwrap();
    assert_eq!((again, svc.renders_done()), (r.clone(), 1));
    svc.evict(1);
    assert!(!r.path.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_only_could_be_see_through_stays_a_small_jpeg() {
    let d = tempfile::tempdir().unwrap();
    let svc = ImageService::new(d.path().join("cache"), 2);
    let solid = Request::new(rgba(d.path(), "poster.png", 255), OutFormat::Jpeg);
    let r = svc.render(solid.clone()).await.unwrap();
    assert_eq!(r.content_type, "image/jpeg");
    assert_eq!(svc.render(solid).await.unwrap(), r);
    assert_eq!(svc.renders_done(), 1);
    // A picture without the channel keeps the entry older versions made.
    let plain = Request::new(png(d.path(), "p.png", 8, 8), OutFormat::Jpeg);
    assert!(!plan(&plain, has_alpha(&plain.path)).keep_alpha);
}

/// With the tag of the database a copy is found by name alone: the original is opened once, also
/// over a restart, and a new tag (the scan saw another file) makes a new copy.
#[tokio::test]
async fn a_known_picture_is_not_opened_again() {
    let d = tempfile::tempdir().unwrap();
    let p = png(d.path(), "a.png", 400, 600);
    let cache = d.path().join("cache");
    let ask = |tag: &str, format, width| {
        let mut r = Request::new(p.clone(), format);
        r.tag = tag.to_owned();
        r.max_width = Some(width);
        r
    };
    let svc = ImageService::new(&cache, 2);
    assert!(svc.recall(&ask("one", OutFormat::Webp, 100)).is_none());
    let first = svc.render(ask("one", OutFormat::Webp, 100)).await.unwrap();
    assert_eq!((svc.renders_done(), svc.originals_opened()), (1, 1));
    // Without the tag the old way: the same copy, but the file is looked at.
    let mut plain = ask("", OutFormat::Webp, 100);
    assert_eq!(svc.render(plain.clone()).await.unwrap(), first);
    assert_eq!((svc.renders_done(), svc.originals_opened()), (1, 2));
    // JPEG asks for see-through parts, which nobody looked for yet.
    let jpeg = svc.render(ask("one", OutFormat::Jpeg, 100)).await.unwrap();
    assert_eq!((svc.renders_done(), svc.originals_opened()), (2, 3));

    let away = d.path().join("away.png");
    fs::rename(&p, &away).unwrap();
    for svc in [svc.clone(), ImageService::new(&cache, 2)] {
        let opened = svc.originals_opened();
        for _ in 0..3 {
            let webp = svc.render(ask("one", OutFormat::Webp, 100)).await.unwrap();
            assert_eq!(webp, first);
            let again = svc.render(ask("one", OutFormat::Jpeg, 100)).await.unwrap();
            assert_eq!(again, jpeg);
        }
        assert_eq!(svc.originals_opened(), opened, "the original was touched");
        assert!(svc.knows(&p, "one") && !svc.knows(&p, "two"));
    }
    plain.max_width = Some(100);
    assert!(svc.render(plain).await.is_err());

    png(d.path(), "a.png", 500, 500);
    let new = svc.render(ask("two", OutFormat::Webp, 100)).await.unwrap();
    assert_ne!(new.etag, first.etag);
    let dims = dimensions(&new.path).unwrap();
    assert_eq!(dims, (100, 100));
}

/// The list of known originals survives a line cut off by a crash.
#[test]
fn a_cut_line_loses_one_picture_only() {
    let d = tempfile::tempdir().unwrap();
    let facts = |w| known::Facts {
        mtime_ns: 7,
        w,
        h: 3,
        alpha: None,
    };
    let list = known::Known::new(d.path());
    list.put(Path::new("/a"), "t", facts(1));
    list.put(Path::new("/b"), "t", facts(2));
    let file = d.path().join("originals.tsv");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, &text[..text.len() - 6]).unwrap();
    let list = known::Known::new(d.path());
    assert_eq!(list.get(Path::new("/b"), "t"), None);
    list.put(Path::new("/c"), "t", facts(4));
    let list = known::Known::new(d.path());
    for (path, w) in [("/a", 1), ("/c", 4)] {
        assert_eq!(list.get(Path::new(path), "t"), Some(facts(w)), "{path}");
    }
}

/// The warm-up after a restart asks for no file at all when the tags are known.
#[test]
fn a_warmed_picture_with_a_tag_needs_no_look_at_the_disk() {
    let d = tempfile::tempdir().unwrap();
    let src = png(d.path(), "poster.png", 800, 600);
    let cache = d.path().join("cache");
    let targets = [WarmTarget {
        path: src.clone(),
        tag: "one".into(),
        widths: vec![320, 64],
    }];
    assert_eq!(
        ImageService::new(&cache, 1).warm(&targets, &|| true).made,
        2
    );
    fs::remove_file(&src).unwrap();
    let again = ImageService::new(&cache, 1).warm(&targets, &|| panic!("opens something"));
    assert_eq!((again.made, again.cached, again.failed), (0, 2, 0));
}
