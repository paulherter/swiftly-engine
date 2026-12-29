//! Books on v1 (ARCHITECTURE.md 11.3): list, detail with parts and chapters, the play grant and
//! the progress of e-books and audiobooks. Same `engine-core` queries, library and parental rules
//! as the Jellyfin routes; progress is the normal user data (position over the whole book).
//!
//! A person without a books library sees an empty list and `404` on a single book (like the other
//! routes: SECURITY.md 2.13). An e-book file is handed out only with `enable_content_downloading`.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use axum::routing::{get, post, put};
use engine_core::{ItemView, ProgressKind, ProgressReport};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, ItemRow, SortField, SortOrder};
use serde::Deserialize;
use swiftly_proto::v1::books as b;

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking, map};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const MAX_START: u32 = 10_000_000;

pub(crate) fn routes() -> Vec<Entry> {
    let small = DefaultBodyLimit::max(16 * 1024);
    vec![
        ("/books", &["GET"], get(list)),
        ("/books/{id}", &["GET"], get(detail)),
        ("/books/{id}/play", &["POST"], post(play).layer(small)),
        ("/books/{id}/progress", &["PUT"], put(progress).layer(small)),
    ]
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListParams {
    /// `ebook` or `audiobook`; none = both.
    kind: Option<String>,
    /// `title` (default) or `added` (newest first).
    sort: Option<String>,
    /// Title contains this text.
    q: Option<String>,
    library_id: Option<Id>,
    /// Only books with a resume position.
    in_progress: Option<bool>,
    start: Option<u32>,
    limit: Option<u32>,
}

fn is_book(k: ItemKind) -> bool {
    matches!(k, ItemKind::Book | ItemKind::AudioBook)
}

fn live_files(row: &ItemRow) -> impl Iterator<Item = &engine_domain::FileRow> {
    row.files
        .iter()
        .filter(|f| f.missing_since.is_none() && f.unreadable_since.is_none())
}

fn card(v: &ItemView) -> b::BookCard {
    let r = &v.row;
    let meta = v.book.as_ref().map(|b| &b.meta);
    let mut files: Vec<_> = live_files(r).collect();
    files.sort_by_key(|f| (f.part_no.unwrap_or(0), f.name.clone()));
    let kind = match r.kind {
        ItemKind::Book => b::BookKind::Ebook,
        ItemKind::AudioBook => b::BookKind::Audiobook,
        _ => b::BookKind::Unknown,
    };
    b::BookCard {
        id: r.id,
        library_id: r.library_id,
        kind,
        title: r.title.clone(),
        sort_title: r.sort_title.clone(),
        author: meta.and_then(|m| m.author.clone()),
        narrator: meta.and_then(|m| m.narrator.clone()),
        series: meta.and_then(|m| m.series.clone()),
        series_no: meta.and_then(|m| m.series_no),
        year: r.year,
        format: files
            .first()
            .and_then(|f| f.name.rsplit_once('.'))
            .map(|(_, e)| e.to_ascii_lowercase()),
        duration_ms: (r.kind == ItemKind::AudioBook)
            .then_some(r.runtime_ms)
            .flatten(),
        part_count: u32::try_from(files.len()).unwrap_or(u32::MAX),
        cover: v
            .images
            .iter()
            .find(|i| matches!(i.kind.as_str(), "primary" | "poster"))
            .map(|i| b::BookCover {
                tag: i.tag.clone(),
                blurhash: i.blurhash.clone(),
            }),
        user_data: v.data.as_ref().map(map::user_data),
        added_at: r.added_at,
    }
}

async fn list(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<ListParams>,
) -> Result<Json<b::BookPage>, ApiError> {
    let kinds = match p.kind.as_deref() {
        None | Some("") => vec![ItemKind::Book, ItemKind::AudioBook],
        Some("ebook") => vec![ItemKind::Book],
        Some("audiobook") => vec![ItemKind::AudioBook],
        Some(_) => return Err(invalid("kind must be ebook or audiobook")),
    };
    let sort = match p.sort.as_deref() {
        None | Some("") | Some("title") => (SortField::SortName, SortOrder::Ascending),
        Some("added") => (SortField::DateCreated, SortOrder::Descending),
        Some(_) => return Err(invalid("sort must be title or added")),
    };
    let start = p.start.unwrap_or(0);
    if start > MAX_START {
        return Err(invalid("start is too large"));
    }
    let search =
        p.q.as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(200).collect::<String>());
    let q = ItemQuery {
        library: p.library_id,
        kinds,
        recursive: true,
        search,
        sort: vec![sort],
        start,
        limit: p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
        is_resumable: p.in_progress.filter(|x| *x),
        ..ItemQuery::default()
    };
    let s = a.session;
    let page = blocking(&st.core, move |c| c.items(&s, q)).await?;
    let items: Vec<b::BookCard> = page.items.iter().map(card).collect();
    Ok(Json(b::BookPage {
        total: page.total.unwrap_or(items.len() as u64),
        start,
        items,
    }))
}

async fn detail(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<b::BookDetail>, ApiError> {
    let s = a.session;
    let can_download = s.user.policy.enable_content_downloading;
    let v = blocking(&st.core, move |c| {
        let v = c.item(&s, id)?;
        if is_book(v.row.kind) {
            Ok(v)
        } else {
            Err(EngineError::NotFound)
        }
    })
    .await?;
    let bv = v.book.clone().unwrap_or_default();
    let ebook_file = (v.row.kind == ItemKind::Book)
        .then(|| v.sources.first().map(|s| s.file.name.clone()))
        .flatten();
    Ok(Json(b::BookDetail {
        book: card(&v),
        overview: v.row.overview.clone(),
        isbn: bv.meta.isbn.clone(),
        asin: bv.meta.asin.clone(),
        language: bv.meta.language.clone(),
        publisher: bv.meta.publisher.clone(),
        genres: v.genres.clone(),
        parts: bv
            .parts
            .iter()
            .map(|p| b::BookPart {
                file_id: p.file_id,
                part_no: p.part_no,
                name: p.name.clone(),
                size: p.size,
                duration_ms: p.duration_ms,
                offset_ms: p.offset_ms,
            })
            .collect(),
        chapters: bv
            .chapters
            .iter()
            .map(|c| b::BookChapter {
                start_ms: c.start_ms,
                title: c.title.clone(),
                part_no: c.part_no,
            })
            .collect(),
        can_download,
        file_name: ebook_file,
    }))
}

async fn play(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<b::BookPlay>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let v = c.item(&s, id)?;
            let ebook = match v.row.kind {
                ItemKind::Book => true,
                ItemKind::AudioBook => false,
                _ => return Err(EngineError::NotFound),
            };
            if ebook && !s.user.policy.enable_content_downloading {
                return Err(EngineError::Forbidden);
            }
            let bv = v.book.clone().unwrap_or_default();
            // An e-book is one file; an audiobook has one grant per part.
            let files: Vec<(Id, u32, u64, i64, i64, String)> = if ebook {
                v.sources
                    .iter()
                    .take(1)
                    .map(|x| (x.file.id, 1, x.file.size, 0, 0, x.file.name.clone()))
                    .collect()
            } else {
                bv.parts
                    .iter()
                    .map(|p| {
                        (
                            p.file_id,
                            p.part_no,
                            p.size,
                            p.duration_ms,
                            p.offset_ms,
                            p.name.clone(),
                        )
                    })
                    .collect()
            };
            if files.is_empty() {
                return Err(EngineError::NotFound);
            }
            let mut parts = Vec::with_capacity(files.len());
            let mut expires_at = i64::MAX;
            for (file_id, part_no, size, duration_ms, offset_ms, name) in files {
                let g = c.prepare_play(&s, id, Some(file_id))?;
                expires_at = expires_at.min(g.session.expires_at);
                parts.push(b::BookPlayPart {
                    file_id,
                    part_no,
                    url: format!("/swiftly/v1/play/{}/file?sig={}", g.session.id, g.sig),
                    mime: engine_core::content_type_for(&name).to_owned(),
                    size,
                    duration_ms,
                    offset_ms,
                });
            }
            Ok(b::BookPlay {
                book_id: id,
                kind: if ebook {
                    b::BookKind::Ebook
                } else {
                    b::BookKind::Audiobook
                },
                expires_at,
                parts,
            })
        })
        .await?,
    ))
}

async fn progress(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(req): V1Json<b::BookProgressRequest>,
) -> Result<Json<b::BookProgress>, ApiError> {
    if req.position_ms.is_some_and(|p| p < 0) {
        return Err(invalid("positionMs is negative"));
    }
    if req.position_ms.is_none() && req.played.is_none() {
        return Err(invalid("send positionMs or played"));
    }
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        if !is_book(c.item(&s, id)?.row.kind) {
            return Err(EngineError::NotFound);
        }
        // `played: true` finishes the book. `played: false` with a place means "listening here":
        // it used to win over the place and reset it to 0, so resume never showed.
        if req.played == Some(true) {
            c.set_played(&s, id, true, None)?;
        } else if let Some(pos) = req.position_ms {
            if req.played == Some(false) {
                c.set_played(&s, id, false, None)?;
            }
            c.report_progress(
                &s,
                ProgressReport {
                    kind: ProgressKind::Progress,
                    item: id,
                    position_ms: Some(pos),
                },
            )?;
        } else if req.played == Some(false) {
            c.set_played(&s, id, false, None)?;
        }
        c.item(&s, id)
    })
    .await?;
    let d = v.data.as_ref();
    let position_ms = d.map_or(0, |d| d.position_ms);
    let duration_ms = (v.row.kind == ItemKind::AudioBook)
        .then_some(v.row.runtime_ms)
        .flatten()
        .filter(|r| *r > 0);
    Ok(Json(b::BookProgress {
        book_id: id,
        position_ms,
        played: d.is_some_and(|d| d.played),
        duration_ms,
        percent: duration_ms.map(|r| (position_ms as f64 * 100.0 / r as f64).clamp(0.0, 100.0)),
    }))
}
