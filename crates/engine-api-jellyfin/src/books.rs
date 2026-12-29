//! Books and audiobooks on the Jellyfin wire (ARCHITECTURE.md 11.3).
//!
//! Jellyfin's own source (`Book`, `AudioBook`, `BookResolver`, `LibraryController`) has no routes
//! of its own for books: a `Book` is an item of `MediaType` "Book" that clients read with
//! `/Items/{id}/Download`; an `AudioBook` is an `Audio` item that clients play with
//! `/Audio/{id}/stream`. Both keep their progress in the normal user data. So this module has no
//! path of its own (`routes()` stays empty, the existing item, stream and download routes serve
//! both kinds); it fills the fields only a book has and builds the chapter list.

use engine_core::ItemView;
use engine_domain::ItemKind;
use swiftly_proto::item::BaseItemDto;
use swiftly_proto::media::ChapterInfo;
use swiftly_proto::{MediaType, Ticks};

use crate::Entry;

/// No book-only routes (see the module text).
pub(crate) fn routes() -> Vec<Entry> {
    Vec::new()
}

/// Author, series and the media type of a book or audiobook.
pub(crate) fn apply(d: &mut BaseItemDto, v: &ItemView) {
    let Some(b) = &v.book else { return };
    if v.row.kind == ItemKind::Book {
        d.media_type = Some(MediaType::Book);
    }
    if let Some(a) = &b.meta.author {
        d.artists = Some(vec![a.clone()]);
        d.album_artist = Some(a.clone());
    }
    if let Some(s) = &b.meta.series {
        d.series_name = Some(s.clone());
        d.album = Some(s.clone());
        if let Some(n) = b.meta.series_no {
            d.index_number = Some(n.floor() as i32);
        }
    }
}

/// The chapter list of an audiobook over all its parts; `None` for anything else (the caller then
/// reads the first file's chapters).
pub(crate) fn chapters(v: &ItemView) -> Option<Vec<ChapterInfo>> {
    let b = v
        .book
        .as_ref()
        .filter(|_| v.row.kind == ItemKind::AudioBook)?;
    Some(
        b.chapters
            .iter()
            .map(|c| ChapterInfo {
                start_position_ticks: Ticks::from_ms(c.start_ms),
                name: Some(c.title.clone()),
                image_tag: None,
                image_date_modified: swiftly_proto::media::default_image_date(),
            })
            .collect(),
    )
}
