#![allow(clippy::unwrap_used)]
use engine_domain::{ImageOwner, ImageRepo, ItemKind, LibraryKind};

use crate::common::{Tmp, items, library, rig};

/// A JPEG with an EXIF block (little endian) that holds only the date taken, plus a frame
/// header of `w` x `h`.
pub(crate) fn jpeg(w: u16, h: u16, taken: &str) -> Vec<u8> {
    let mut t = b"II*\0".to_vec();
    t.extend(8u32.to_le_bytes());
    t.extend(1u16.to_le_bytes());
    t.extend(0x8769u16.to_le_bytes());
    t.extend(4u16.to_le_bytes());
    t.extend(1u32.to_le_bytes());
    t.extend(26u32.to_le_bytes());
    t.extend(0u32.to_le_bytes());
    t.extend(1u16.to_le_bytes());
    t.extend(0x9003u16.to_le_bytes());
    t.extend(2u16.to_le_bytes());
    t.extend(20u32.to_le_bytes());
    t.extend(44u32.to_le_bytes());
    t.extend(0u32.to_le_bytes());
    t.extend(taken.as_bytes());
    t.push(0);
    let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
    j.extend(((t.len() + 8) as u16).to_be_bytes());
    j.extend(b"Exif\0\0");
    j.extend(t);
    j.extend([0xFF, 0xC0, 0, 11, 8]);
    j.extend(h.to_be_bytes());
    j.extend(w.to_be_bytes());
    j.extend([1, 1, 0x11, 0]);
    j
}

#[test]
fn folders_photos_and_videos_become_a_tree_without_probing_photos() {
    let r = rig();
    let t = Tmp::new("photos");
    t.file(
        "Urlaub/Strand/a.jpg",
        &jpeg(400, 300, "2021:06:05 14:30:00"),
    );
    t.file(
        "Urlaub/b.PNG",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x02\x80\0\0\x01\xe0",
    );
    t.file("Urlaub/clip.mp4", b"video");
    t.file("root.jpeg", &jpeg(10, 20, "2019:01:01 00:00:00"));
    t.file("Urlaub/notes.txt", b"no");
    let lib = library(&r, LibraryKind::Photos, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();

    let albums = items(&r, ItemKind::PhotoAlbum);
    assert_eq!(albums.len(), 2);
    let urlaub = albums.iter().find(|a| a.title == "Urlaub").unwrap();
    let strand = albums.iter().find(|a| a.title == "Strand").unwrap();
    assert_eq!(strand.parent_id, Some(urlaub.id));
    assert_eq!(urlaub.parent_id, None);

    let photos = items(&r, ItemKind::Photo);
    assert_eq!(photos.len(), 3);
    let a = photos.iter().find(|p| p.title == "a").unwrap();
    assert_eq!(a.parent_id, Some(strand.id));
    assert_eq!(a.premiere_at, Some(1_622_903_400_000));
    assert_eq!(a.year, Some(2021));
    let root = photos.iter().find(|p| p.title == "root").unwrap();
    assert_eq!(root.parent_id, None);

    let videos = items(&r, ItemKind::Video);
    assert_eq!(videos.len(), 1);
    assert_eq!(videos[0].title, "clip");
    assert_eq!(videos[0].parent_id, Some(urlaub.id));
    // Only the video went to ffprobe.
    assert_eq!(r.probe.count(), 1);

    // The photo itself is its Primary image, with the size from the header.
    let imgs = ImageRepo::list(&r.repos, ImageOwner::Item, a.id).unwrap();
    let primary = imgs.iter().find(|i| i.kind == "primary").unwrap();
    assert!(primary.path.ends_with("Urlaub/Strand/a.jpg"));
    assert_eq!((primary.width, primary.height), (Some(400), Some(300)));

    // A rescan changes nothing.
    let before = r.repos.all_items().len();
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.repos.all_items().len(), before);
    assert_eq!(r.probe.count(), 1);
}

#[test]
fn artwork_names_video_thumbnails_and_extensions_follow_jellyfin() {
    let r = rig();
    let t = Tmp::new("photonames");
    // Two files of one shot stay two photos.
    t.file("Fotos/IMG_0001.HEIC", b"heic");
    t.file("Fotos/IMG_0001.JPG", &jpeg(8, 6, "2020:02:02 10:00:00"));
    // Artwork names and the thumbnail of a video are no photos.
    t.file("Fotos/folder.jpg", &jpeg(8, 6, "2020:02:02 10:00:00"));
    t.file("Fotos/Poster-1.png", b"\x89PNG\r\n\x1a\n");
    t.file("Fotos/Hochzeit.mp4", b"video");
    t.file(
        "Fotos/Hochzeit-thumb.jpg",
        &jpeg(8, 6, "2020:02:02 10:00:00"),
    );
    // A folder with only a video in it is a plain folder.
    t.file("Nur Video/film.mp4", b"video");
    let lib = library(&r, LibraryKind::Photos, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();

    let mut photos: Vec<String> = items(&r, ItemKind::Photo)
        .into_iter()
        .map(|p| p.title)
        .collect();
    photos.sort();
    assert_eq!(photos, ["IMG_0001", "IMG_0001"]);
    let folders = items(&r, ItemKind::Folder);
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].title, "Nur Video");
    let albums = items(&r, ItemKind::PhotoAlbum);
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].title, "Fotos");
}

/// Answers a photo preview with a fixed JPEG and counts the calls.
struct FakePreview(std::sync::atomic::AtomicUsize);

impl engine_media::Thumbnailer for FakePreview {
    fn thumbnail_at(
        &self,
        _f: &std::path::Path,
        _s: f64,
    ) -> Result<Vec<u8>, engine_domain::ProbeError> {
        Err(engine_domain::ProbeError::Unsupported)
    }

    fn photo_preview(&self, _f: &std::path::Path) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(jpeg(320, 240, "2020:02:02 10:00:00"))
    }
}

#[test]
fn a_heic_photo_gets_its_preview_as_primary_image() {
    use std::sync::Arc;
    let r = crate::common::rig();
    let prev = Arc::new(FakePreview(std::sync::atomic::AtomicUsize::new(0)));
    let scanner = Arc::new(
        engine_scan::Scanner::new(
            engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
            Arc::clone(&r.probe) as Arc<dyn engine_domain::HeaderProbe>,
            engine_scan::ScanConfig::new(r.cache.0.clone()),
        )
        .with_thumbnailer(Arc::clone(&prev) as Arc<dyn engine_media::Thumbnailer>),
    );
    let t = Tmp::new("heicprev");
    t.file("Fotos/IMG_0001.HEIC", b"heic");
    t.file("Fotos/b.jpg", &jpeg(8, 6, "2020:02:02 10:00:00"));
    let lib = library(&r, LibraryKind::Photos, &[&t.0]);
    scanner.scan_library(lib.id).unwrap();

    let photos = items(&r, ItemKind::Photo);
    let heic = photos.iter().find(|p| p.title == "IMG_0001").unwrap();
    let imgs = ImageRepo::list(&r.repos, ImageOwner::Item, heic.id).unwrap();
    let primary = imgs.iter().find(|i| i.kind == "primary").unwrap();
    assert!(primary.path.contains("thumbs/photos/"), "{}", primary.path);
    assert!(std::path::Path::new(&primary.path).is_file());
    assert_eq!((primary.width, primary.height), (Some(320), Some(240)));
    assert_eq!(prev.0.load(std::sync::atomic::Ordering::SeqCst), 1);

    // A rescan keeps the preview and does not make it again.
    scanner.scan_library(lib.id).unwrap();
    assert_eq!(prev.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A JPEG whose only EXIF entry is the orientation, with a frame header of `w` x `h`.
fn jpeg_oriented(w: u16, h: u16, o: u16) -> Vec<u8> {
    let mut t = b"II*\0".to_vec();
    t.extend(8u32.to_le_bytes());
    t.extend(1u16.to_le_bytes());
    t.extend(0x0112u16.to_le_bytes());
    t.extend(3u16.to_le_bytes());
    t.extend(1u32.to_le_bytes());
    t.extend(o.to_le_bytes());
    t.extend(0u16.to_le_bytes());
    t.extend(0u32.to_le_bytes());
    let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
    j.extend(((t.len() + 8) as u16).to_be_bytes());
    j.extend(b"Exif\0\0");
    j.extend(t);
    j.extend([0xFF, 0xC0, 0, 11, 8]);
    j.extend(h.to_be_bytes());
    j.extend(w.to_be_bytes());
    j.extend([1, 1, 0x11, 0]);
    j
}

#[test]
fn a_rotated_photo_reports_its_upright_size() {
    let r = rig();
    let t = Tmp::new("upright");
    t.file("Fotos/p.jpg", &jpeg_oriented(400, 300, 6));
    let lib = library(&r, LibraryKind::Photos, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let p = &items(&r, ItemKind::Photo)[0];
    let imgs = ImageRepo::list(&r.repos, ImageOwner::Item, p.id).unwrap();
    assert_eq!((imgs[0].width, imgs[0].height), (Some(300), Some(400)));
}

#[test]
fn a_renamed_photo_keeps_a_picture_that_is_there() {
    let r = rig();
    let t = Tmp::new("photo-rename");
    let old = t.file("Urlaub/a.jpg", &jpeg(400, 300, "2021:06:05 14:30:00"));
    let lib = library(&r, LibraryKind::Photos, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let id = items(&r, ItemKind::Photo)[0].id;
    let new = t.0.join("Urlaub/b.jpg");
    std::fs::rename(&old, &new).unwrap();
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Photo)[0].id, id);
    let imgs = ImageRepo::list(&r.repos, ImageOwner::Item, id).unwrap();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].path, new.to_string_lossy());
}
