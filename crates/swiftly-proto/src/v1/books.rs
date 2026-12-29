// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Wire forms of the books API (`/swiftly/v1/books`, ARCHITECTURE.md 11.3): e-books and
//! audiobooks, their parts and chapters, the play grant and the progress. Types only.

use serde::{Deserialize, Serialize};

use super::{Id, UserData};

/// What a book is: a file to read or an audiobook to listen to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BookKind {
    Ebook,
    Audiobook,
    #[serde(other)]
    Unknown,
}

/// The cover: load it from `GET /images/{bookId}/primary?tag=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookCover {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blurhash: Option<String>,
}

/// One book in a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookCard {
    pub id: Id,
    pub library_id: Id,
    pub kind: BookKind,
    pub title: String,
    pub sort_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_no: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    /// File extension of an e-book (`epub`, `pdf`, ...); the first part's for an audiobook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Whole length of an audiobook in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// Files of the book (audio parts; 1 for an e-book).
    pub part_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<BookCover>,
    /// Position over the whole book in ms, played flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data: Option<UserData>,
    pub added_at: i64,
}

/// `GET /books`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookPage {
    pub items: Vec<BookCard>,
    pub total: u64,
    pub start: u32,
}

/// One audio file of an audiobook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookPart {
    pub file_id: Id,
    /// 1-based, in play order.
    pub part_no: u32,
    pub name: String,
    pub size: u64,
    pub duration_ms: i64,
    /// Where this part starts inside the whole book.
    pub offset_ms: i64,
}

/// A chapter mark counted from the start of the whole book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookChapter {
    pub start_ms: i64,
    pub title: String,
    pub part_no: u32,
}

/// `GET /books/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookDetail {
    pub book: BookCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isbn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    pub genres: Vec<String>,
    /// Audiobook files in play order; empty for an e-book.
    pub parts: Vec<BookPart>,
    /// Audiobook chapters over the whole book; empty for an e-book.
    pub chapters: Vec<BookChapter>,
    /// The person may fetch an e-book file (`enable_content_downloading`).
    pub can_download: bool,
    /// File name of an e-book.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

/// `POST /books/{id}/play`: signed URLs, valid for the book's length plus a margin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookPlay {
    pub book_id: Id,
    pub kind: BookKind,
    pub expires_at: i64,
    /// One entry per audio part (in order); one for an e-book.
    pub parts: Vec<BookPlayPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookPlayPart {
    pub file_id: Id,
    pub part_no: u32,
    /// `/swiftly/v1/play/{session}/file?sig=...`, Range supported.
    pub url: String,
    pub mime: String,
    pub size: u64,
    pub duration_ms: i64,
    pub offset_ms: i64,
}

/// `PUT /books/{id}/progress`: a position over the whole book, or the read flag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookProgressRequest {
    #[serde(default)]
    pub position_ms: Option<i64>,
    /// `true` = read/finished, `false` = unread (the position goes back to 0).
    #[serde(default)]
    pub played: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BookProgress {
    pub book_id: Id,
    pub position_ms: i64,
    pub played: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// 0 to 100 for an audiobook with a known length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
}
