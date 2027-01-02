//! Music on v1 (W7 "Music server twins"): clean read routes for artists, albums, tracks, genres and
//! search, the person's play queue, the audio play plan and the "Neu erschienen" row. The same
//! `engine-core` queries and library, parental and tag rules as the Jellyfin music routes and the
//! OpenSubsonic adapter; every decision (sort names and labels, what a browser can play, lossless)
//! is made here, so the web only shows it.
//!
//! A person without a music library sees empty lists and `404` on a single item (never `403`, like
//! the video routes: SECURITY.md 2.13). Music is never converted: the plan is Direct Play or "needs
//! another player", and says why.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use engine_core::music_mix::MixKind;
use engine_core::music_queue::{MusicQueue, QUEUE_MAX, Repeat};
use engine_core::{Core, ItemView, Session, SongFacts};
use engine_domain::artist_profile::{ArtistProfileState, profile_key};
use engine_domain::music_requests::{
    ArtistPictureSource, CoverImage, CoverSource, MusicNewRelease, NEW_RELEASE_BATCH,
    NewReleaseCatalog, TopArtistCatalog,
};
use engine_domain::search_text::TitleSearch;
use engine_domain::{
    EngineError, Id, ItemKind, ItemQuery, LibraryKind, Playlist, PlaylistMedia, Provider,
    SortField, SortOrder, StreamKind,
};
use serde::{Deserialize, Serialize};
use swiftly_proto::v1::music::{
    AlbumCard, AlbumDetail, AlbumKind, ArtistCard, ArtistDetail, ArtistRelated, AudioFormat,
    AudioPlan, BrowserSupport, Cover, Disc, FavouriteTracks, FollowState, LyricLine, Lyrics,
    MixCard, MixKind as WireMixKind, Mixes, MusicHome, MusicPage, MusicSummary, OverviewSource,
    PictureCredit, PlaylistCard, PlaylistDetail, PlaylistList, QueueView, Radio, Ref,
    Repeat as WireRepeat, SearchFound, SortOption, TrackDetail, TrackRow,
};
use swiftly_proto::v1::play as p;

use crate::discover::wants_german;
use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking, map};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const MAX_START: u32 = 10_000_000;
/// Most rows a list that is sorted here reads.
const SORT_CAP: usize = 50_000;
/// Most artists the new-release row asks about (the newest in the library first).
const NEW_ARTISTS: usize = 100;
/// Most rows of an artist's `topTracks`.
const TOP_TRACKS: u32 = 10;

pub(crate) fn routes() -> Vec<Entry> {
    // The longest queue: an id is 36 characters, two quotes and a comma.
    let queue_body = DefaultBodyLimit::max(QUEUE_MAX * 40 + 4 * 1024);
    let small = DefaultBodyLimit::max(64 * 1024);
    let all: Vec<Entry> = vec![
        ("/music", &["GET"], get(summary)),
        ("/music/home", &["GET"], get(home)),
        ("/music/playlists", &["GET"], get(playlists)),
        ("/music/playlists/{id}", &["GET"], get(playlist)),
        ("/music/artists", &["GET"], get(artists)),
        ("/music/artists/{id}", &["GET"], get(artist)),
        ("/music/artists/{id}/related", &["GET"], get(artist_related)),
        (
            "/music/artists/{id}/follow",
            &["PUT", "DELETE"],
            put(follow_artist).delete(unfollow_artist),
        ),
        ("/music/follows", &["GET"], get(follows)),
        ("/music/albums", &["GET"], get(albums)),
        ("/music/albums/{id}", &["GET"], get(album)),
        ("/music/tracks", &["GET"], get(tracks)),
        ("/music/tracks/{id}", &["GET"], get(track)),
        (
            "/music/tracks/{id}/plan",
            &["POST"],
            post(plan).layer(small),
        ),
        ("/music/tracks/{id}/lyrics", &["GET"], get(lyrics)),
        ("/music/genres", &["GET"], get(genres)),
        ("/music/search", &["GET"], get(search)),
        (
            "/music/queue",
            &["GET", "PUT", "PATCH", "DELETE"],
            get(queue_get)
                .put(queue_put)
                .patch(queue_patch)
                .delete(queue_delete)
                .layer(queue_body),
        ),
        (
            "/music/queue/append",
            &["POST"],
            post(queue_append).layer(queue_body),
        ),
        ("/music/radio", &["GET"], get(radio)),
        ("/music/mixes", &["GET"], get(mixes)),
        ("/music/mixes/{id}", &["GET"], get(mix_tracks)),
        ("/music/discover/new-releases", &["GET"], get(new_releases)),
        ("/music/cover/{kind}/{mbid}", &["GET"], get(music_cover)),
        (
            "/music/artist-picture/{mbid}",
            &["GET"],
            get(music_artist_picture),
        ),
    ];
    // Every music read can be asked again with its `ETag` (`304` when nothing changed).
    all.into_iter()
        .map(|(path, methods, route)| {
            (
                path,
                methods,
                route.layer(axum::middleware::from_fn(crate::etag::revalidate)),
            )
        })
        .collect()
}

// ---- mapping ----

pub(crate) fn first_cover(owner: Id, v: &ItemView) -> Option<Cover> {
    let imgs = map::image_refs(&v.images);
    imgs.get("primary").map(|r| Cover {
        item_id: owner,
        tag: r.tag.clone(),
        blurhash: r.blurhash.clone(),
        color: r.color.clone(),
    })
}

pub(crate) fn mbid_of(v: &ItemView, p: Provider) -> Option<String> {
    v.row
        .provider_ids
        .iter()
        .find(|(k, _)| *k == p)
        .map(|(_, id)| id.clone())
}

fn user_flags(v: &ItemView) -> (bool, bool, u32) {
    v.data.as_ref().map_or((false, false, 0), |d| {
        (d.is_favorite, d.played, d.play_count)
    })
}

fn artist_card(v: &ItemView) -> ArtistCard {
    let c = v.counts.unwrap_or_default();
    ArtistCard {
        id: v.row.id,
        name: v.row.title.clone(),
        sort_name: v.row.sort_title.clone(),
        album_count: c.children,
        track_count: c.recursive.saturating_sub(c.children),
        cover: first_cover(v.row.id, v),
        is_favorite: user_flags(v).0,
        added_at: v.row.added_at,
        mbid: mbid_of(v, Provider::MusicBrainzArtist),
    }
}

fn album_card(v: &ItemView) -> AlbumCard {
    let track_count = v.counts.unwrap_or_default().children;
    AlbumCard {
        id: v.row.id,
        title: v.row.title.clone(),
        sort_title: v.row.sort_title.clone(),
        artist: v
            .music
            .as_ref()
            .and_then(|m| m.artist.as_ref())
            .map(|(id, name)| Ref {
                id: *id,
                name: name.clone(),
            }),
        year: v.row.year,
        track_count,
        duration_ms: v.row.runtime_ms,
        cover: first_cover(v.row.id, v),
        is_favorite: user_flags(v).0,
        added_at: v.row.added_at,
        mbid: mbid_of(v, Provider::MusicBrainzReleaseGroup),
        kind: Some(AlbumKind::of(&v.row.title, track_count, v.row.runtime_ms)),
    }
}

/// Codecs a file can hold without losing anything.
fn is_lossless(codec: &str) -> bool {
    let c = codec.to_ascii_lowercase();
    matches!(
        c.as_str(),
        "flac" | "alac" | "ape" | "wavpack" | "tta" | "tak" | "mlp" | "truehd"
    ) || c.starts_with("pcm_")
}

/// What current browsers make of a codec (the rule the web shows, not a guess in TypeScript).
pub fn browser_support(codec: &str) -> BrowserSupport {
    match codec.to_ascii_lowercase().as_str() {
        "mp3" | "aac" | "flac" | "opus" | "vorbis" => BrowserSupport::All,
        c if c.starts_with("pcm_s16") || c.starts_with("pcm_s24") => BrowserSupport::All,
        // Safari and the Apple stack only.
        "alac" | "ac3" | "eac3" => BrowserSupport::Limited,
        _ => BrowserSupport::None,
    }
}

/// The MIME type a browser's `canPlayType` knows the file by.
fn mime_of(container: &str, ext: &str, codec: Option<&str>) -> &'static str {
    let words: Vec<String> = container
        .split(',')
        .map(|w| w.trim().to_ascii_lowercase())
        .collect();
    let has = |n: &str| words.iter().any(|w| w == n) || ext == n;
    match codec.map(str::to_ascii_lowercase).as_deref() {
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("opus" | "vorbis") if has("webm") || has("matroska") => "audio/webm",
        Some("opus") => "audio/ogg; codecs=opus",
        Some("vorbis") => "audio/ogg; codecs=vorbis",
        Some(c) if c.starts_with("pcm_") => "audio/wav",
        Some("alac") => "audio/mp4; codecs=alac",
        Some("aac") if has("mp4") || has("m4a") || has("mov") => "audio/mp4",
        Some("aac") => "audio/aac",
        _ if has("mp3") => "audio/mpeg",
        _ if has("flac") => "audio/flac",
        _ if has("wav") => "audio/wav",
        _ if has("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

fn format_of(v: &ItemView) -> Option<AudioFormat> {
    let src = v.sources.first()?;
    let info = src.info.as_ref();
    let audio = info.and_then(|i| i.streams.iter().find(|s| s.kind == Some(StreamKind::Audio)));
    let codec = audio.and_then(|a| a.codec.clone());
    Some(AudioFormat {
        file_id: src.file.id,
        container: info.map(|i| i.container.clone()).unwrap_or_default(),
        bitrate_kbps: info
            .and_then(|i| i.bitrate)
            .or_else(|| audio.and_then(|a| a.bit_rate))
            .and_then(|b| u32::try_from(b / 1000).ok()),
        sample_rate_hz: audio.and_then(|a| a.sample_rate),
        channels: audio.and_then(|a| a.channels),
        bit_depth: audio.and_then(|a| a.bit_depth),
        lossless: codec.as_deref().is_some_and(is_lossless),
        size_bytes: src.file.size,
        browser_support: codec
            .as_deref()
            .map_or(BrowserSupport::None, browser_support),
        codec,
    })
}

/// The people an artist tag names (`engine_core::split_artist_names`), in its order.
fn people_of(tag: &str, album_artist: Option<&Ref>) -> Vec<Ref> {
    let mut names = engine_core::split_artist_names(tag);
    if names.is_empty() {
        names.push(tag.to_owned());
    }
    names
        .into_iter()
        .map(|n| match album_artist {
            Some(a) if engine_core::artist_key(&a.name) == engine_core::artist_key(&n) => a.clone(),
            _ => Ref {
                id: engine_api_jellyfin::performing_artist_id(&n),
                name: n,
            },
        })
        .collect()
}

fn track_row(v: &ItemView) -> TrackRow {
    let n = v.row.numbers.unwrap_or_default();
    let album_artist = v
        .music
        .as_ref()
        .and_then(|m| m.artist.as_ref())
        .map(|(id, name)| Ref {
            id: *id,
            name: name.clone(),
        });
    // The tag names somebody else than the album artist (a guest, a compilation): the people in it,
    // each with an id that opens a page. The album artist keeps their own.
    let tag = v.music.as_ref().and_then(|m| m.track_artist.as_deref());
    let artists: Vec<Ref> = match tag {
        Some(t) => people_of(t, album_artist.as_ref()),
        None => album_artist.iter().cloned().collect(),
    };
    let artist = artists.first().map(|first| Ref {
        id: first.id,
        name: tag.map_or_else(|| first.name.clone(), str::to_owned),
    });
    let (is_favorite, played, play_count) = user_flags(v);
    let cover = v
        .music
        .as_ref()
        .and_then(|m| {
            let (album, _) = m.album.as_ref()?;
            m.album_image_tag.as_ref().map(|tag| Cover {
                item_id: *album,
                tag: tag.clone(),
                blurhash: None,
                color: None,
            })
        })
        .or_else(|| first_cover(v.row.id, v));
    TrackRow {
        id: v.row.id,
        title: v.row.title.clone(),
        album: v
            .music
            .as_ref()
            .and_then(|m| m.album.as_ref())
            .map(|(id, name)| Ref {
                id: *id,
                name: name.clone(),
            }),
        artist,
        artists,
        album_artist,
        disc_number: n.season.unwrap_or(1).max(1),
        track_number: n.episode.unwrap_or(0),
        year: v.row.year,
        duration_ms: v.row.runtime_ms,
        cover,
        is_favorite,
        played,
        play_count,
        has_lyrics: v.music.as_ref().is_some_and(|m| m.has_lyrics),
        gain_db: v
            .music
            .as_ref()
            .and_then(|m| m.gain)
            .and_then(|g| g.track_db),
        format: format_of(v),
    }
}

// ---- paging and sorting ----

fn start_of(cursor: Option<&str>) -> Result<u32, ApiError> {
    match cursor {
        None | Some("") => Ok(0),
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse().ok())
            .filter(|n| *n <= MAX_START)
            .ok_or_else(|| invalid("cursor is not valid")),
    }
}

fn page_of<T>(
    items: Vec<T>,
    total: u64,
    start: u32,
    sort: &'static str,
    sorts: Vec<SortOption>,
) -> MusicPage<T> {
    let got = u32::try_from(items.len()).unwrap_or(u32::MAX);
    let next = start.saturating_add(got);
    MusicPage {
        next_cursor: (got > 0 && u64::from(next) < total).then(|| format!("o{next}")),
        items,
        total,
        sort: sort.to_owned(),
        sorts,
    }
}

/// The sort of `GET /music/tracks` for "shuffle all". Not in `sorts`: it is a way to play, not to list.
const RANDOM: &str = "random";

/// The number behind a `seed` text, another one for each person.
fn seed_of(s: &Session, text: &str) -> u64 {
    blake3::hash(format!("{}:{text}", s.user.id).as_bytes())
        .as_bytes()
        .first_chunk::<8>()
        .map_or(0, |b| u64::from_le_bytes(*b))
}

/// A cursor of a random list is `o<offset>r<seed>`: every page after the first carries the order it
/// belongs to, so a client that names no seed gets each song once too. Gives the plain cursor and the seed.
fn random_cursor(cursor: Option<String>) -> Result<(Option<String>, Option<u64>), ApiError> {
    let Some((at, seed)) = cursor.as_deref().and_then(|c| c.split_once('r')) else {
        return Ok((cursor, None));
    };
    match u64::from_str_radix(seed, 16) {
        Ok(seed) if !at.is_empty() => Ok((Some(at.to_owned()), Some(seed))),
        _ => Err(invalid("cursor is not valid")),
    }
}

/// Every row of a query, in chunks, up to `cap`.
pub(crate) fn fetch_all(
    c: &Core,
    s: &Session,
    q: &ItemQuery,
    with_sources: bool,
    cap: usize,
) -> Result<Vec<ItemView>, EngineError> {
    let mut out = Vec::new();
    let mut start = 0u32;
    loop {
        let mut page = q.clone();
        page.start = start;
        page.limit = ItemQuery::MAX_LIMIT;
        let got = c.items_ex(s, page, with_sources)?.items;
        let n = got.len();
        out.extend(got);
        if n < ItemQuery::MAX_LIMIT as usize || out.len() >= cap {
            break;
        }
        start += ItemQuery::MAX_LIMIT;
    }
    out.truncate(cap);
    Ok(out)
}

fn labels(de: bool, ids: &[(&'static str, &str, &str)]) -> Vec<SortOption> {
    ids.iter()
        .map(|(id, en, ger)| SortOption {
            id: (*id).to_owned(),
            label: (if de { ger } else { en }).to_string(),
        })
        .collect()
}

fn artist_sorts(de: bool) -> Vec<SortOption> {
    labels(
        de,
        &[
            ("alpha", "A to Z", "A bis Z"),
            ("newest", "Recently added", "Neu hinzugefügt"),
            ("albums", "Most albums", "Meiste Alben"),
        ],
    )
}

fn album_sorts(de: bool) -> Vec<SortOption> {
    labels(
        de,
        &[
            ("newest", "Recently added", "Neu hinzugefügt"),
            ("recent", "Recently played", "Zuletzt gehört"),
            ("alpha", "A to Z", "A bis Z"),
            ("artist", "Artist", "Künstler"),
            ("year", "Year", "Jahr"),
        ],
    )
}

fn track_sorts(de: bool) -> Vec<SortOption> {
    labels(
        de,
        &[
            ("alpha", "A to Z", "A bis Z"),
            ("newest", "Recently added", "Neu hinzugefügt"),
            ("recent", "Recently played", "Zuletzt gehört"),
            ("played", "Most played", "Am häufigsten gehört"),
            ("album", "Album order", "Album-Reihenfolge"),
            ("liked", "Recently liked", "Zuletzt geliked"),
        ],
    )
}

/// Every sort id of every list (the page answers with a `&'static str` of this table).
const KNOWN_SORTS: [&str; 9] = [
    "alpha", "newest", "recent", "artist", "year", "albums", "played", "album", "liked",
];

fn sort_id(
    given: Option<&str>,
    default: &'static str,
    ok: &[SortOption],
) -> Result<&'static str, ApiError> {
    match given.filter(|g| !g.is_empty()) {
        None => Ok(default),
        Some(g) => ok
            .iter()
            .find(|o| o.id == g)
            .and_then(|o| KNOWN_SORTS.iter().copied().find(|k| *k == o.id))
            .ok_or_else(|| invalid("unknown sort")),
    }
}

fn many(v: &Option<String>) -> Vec<String> {
    v.iter()
        .flat_map(|g| g.split(','))
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .take(20)
        .map(str::to_owned)
        .collect()
}

fn check_text(q: &Option<String>) -> Result<Option<String>, ApiError> {
    match q.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if t.chars().count() > 200 => Err(invalid("q is too long")),
        Some(t) => Ok(Some(t.to_owned())),
        None => Ok(None),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListParams {
    sort: Option<String>,
    /// Name or title contains this text.
    q: Option<String>,
    /// Comma separated genre names (any of them).
    genre: Option<String>,
    /// Comma separated years.
    year: Option<String>,
    library_id: Option<Id>,
    artist_id: Option<Id>,
    album_id: Option<Id>,
    favorite: Option<bool>,
    /// Any text: `GET /music/tracks?sort=random` gives the same order for the same seed.
    seed: Option<String>,
    /// Comma separated track ids (at most 200): `GET /music/tracks` answers exactly these, in this order.
    ids: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

/// Most ids `GET /music/tracks?ids=` takes.
const IDS_MAX: usize = 200;

/// Parses a comma separated id list: bad ids are a `400`, more than `max` too.
fn id_list(text: &str, max: usize) -> Result<Vec<Id>, ApiError> {
    let mut out = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if out.len() >= max {
            return Err(invalid("too many ids"));
        }
        out.push(Id::from_hex(part).map_err(|_| invalid("not a list of ids"))?);
    }
    Ok(out)
}

impl ListParams {
    fn query(&self, kind: ItemKind) -> Result<(ItemQuery, u32, u32), ApiError> {
        let start = start_of(self.cursor.as_deref())?;
        let limit = self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let mut years = Vec::new();
        for y in many(&self.year) {
            years.push(
                y.parse::<i32>()
                    .map_err(|_| invalid("year is not a number"))?,
            );
        }
        let q = ItemQuery {
            library: self.library_id,
            parent: self.album_id.or(self.artist_id),
            kinds: vec![kind],
            recursive: true,
            search: check_text(&self.q)?,
            genres: many(&self.genre),
            years,
            is_favorite: self.favorite,
            start,
            limit,
            ..ItemQuery::default()
        };
        Ok((q, start, limit))
    }
}

/// The albums of the played tracks, and what was played of each.
struct PlayedAlbums {
    /// The album of the newest played track first.
    albums: Vec<Id>,
    /// Album id to how many of its tracks were played.
    tracks_played: HashMap<Id, u32>,
    /// Album id to the sum of the play counts of its tracks.
    plays: HashMap<Id, u32>,
}

/// The albums in the order their tracks were played: the album of the newest played track first.
fn albums_by_play(c: &Core, s: &Session, lib: Option<Id>) -> Result<Vec<ItemView>, EngineError> {
    albums_by_id(c, s, &played_albums(c, s, lib)?.albums)
}

/// These albums as they are shown, in this order.
fn albums_by_id(c: &Core, s: &Session, ids: &[Id]) -> Result<Vec<ItemView>, EngineError> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(200) {
        let mut found: HashMap<Id, ItemView> = (c.items_ex(s, albums_among(chunk), false)?.items)
            .into_iter()
            .map(|v| (v.row.id, v))
            .collect();
        out.extend(chunk.iter().filter_map(|id| found.remove(id)));
    }
    Ok(out)
}

fn albums_among(ids: &[Id]) -> ItemQuery {
    ItemQuery {
        ids: ids.to_vec(),
        kinds: vec![ItemKind::Album],
        limit: ItemQuery::MAX_LIMIT,
        skip_total: true,
        ..ItemQuery::default()
    }
}

fn played_albums(c: &Core, s: &Session, lib: Option<Id>) -> Result<PlayedAlbums, EngineError> {
    let q = ItemQuery {
        library: lib,
        recursive: true,
        is_played: Some(true),
        sort: vec![(SortField::DatePlayed, SortOrder::Descending)],
        skip_total: true,
        ..ItemQuery::default()
    };
    let mut tracks_played: HashMap<Id, u32> = HashMap::new();
    let mut plays: HashMap<Id, u32> = HashMap::new();
    let mut order: Vec<Id> = Vec::new();
    for t in c.song_plays(s, q, 5_000)? {
        let Some(album) = t.album else { continue };
        let n = tracks_played.entry(album).or_default();
        if *n == 0 {
            order.push(album);
        }
        *n += 1;
        *plays.entry(album).or_default() += t.plays.max(1);
    }
    let mut seen: HashSet<Id> = HashSet::new();
    for chunk in order.chunks(200) {
        seen.extend(c.list_ids(s, albums_among(chunk), chunk.len())?);
    }
    order.retain(|id| seen.contains(id));
    Ok(PlayedAlbums {
        albums: order,
        tracks_played,
        plays,
    })
}

// ---- summary ----

/// Who has music and how much: what `GET /music` and the head of `GET /music/home` say.
fn summary_of(c: &Core, s: &Session) -> Result<MusicSummary, EngineError> {
    let libraries: Vec<Ref> = c
        .views(s)?
        .into_iter()
        .filter(|l| l.kind == LibraryKind::Music)
        .map(|l| Ref {
            id: l.id,
            name: l.name,
        })
        .collect();
    if libraries.is_empty() {
        return Ok(MusicSummary {
            available: false,
            libraries,
            artist_count: 0,
            album_count: 0,
            track_count: 0,
        });
    }
    Ok(MusicSummary {
        available: true,
        libraries,
        artist_count: c.count_kind(s, ItemKind::Artist)?,
        album_count: c.count_kind(s, ItemKind::Album)?,
        track_count: c.count_kind(s, ItemKind::Track)?,
    })
}

async fn summary(State(st): State<V1State>, a: Authed) -> Result<Json<MusicSummary>, ApiError> {
    let s = a.session;
    Ok(Json(blocking(&st.core, move |c| summary_of(c, &s)).await?))
}

// ---- artists ----

async fn artists(
    State(st): State<V1State>,
    a: Authed,
    headers: HeaderMap,
    V1Query(p): V1Query<ListParams>,
) -> Result<Json<MusicPage<ArtistCard>>, ApiError> {
    let de = wants_german(&headers);
    let sorts = artist_sorts(de);
    let sort = sort_id(p.sort.as_deref(), "alpha", &sorts)?;
    let (mut q, start, limit) = p.query(ItemKind::Artist)?;
    // An artist is filed under no album or artist parent.
    q.parent = None;
    let s = a.session;
    let (items, total) = blocking(&st.core, move |c| {
        match sort {
            "alpha" => q.sort = vec![(SortField::SortName, SortOrder::Ascending)],
            "newest" => q.sort = vec![(SortField::DateCreated, SortOrder::Descending)],
            _ => {
                let mut all = fetch_all(c, &s, &q, false, SORT_CAP)?;
                all.sort_by(|a, b| {
                    let n = |v: &ItemView| v.counts.unwrap_or_default().children;
                    n(b).cmp(&n(a))
                        .then(a.row.sort_title.cmp(&b.row.sort_title))
                });
                let total = all.len() as u64;
                let items = all
                    .iter()
                    .skip(start as usize)
                    .take(limit as usize)
                    .map(artist_card)
                    .collect();
                return Ok((items, total));
            }
        }
        let page = c.items_ex(&s, q, false)?;
        Ok((
            page.items.iter().map(artist_card).collect::<Vec<_>>(),
            page.total.unwrap_or(0),
        ))
    })
    .await?;
    Ok(Json(page_of(items, total, start, sort, sorts)))
}

/// The credits of what the engine filled into an artist from the open sources. A credit counts
/// only while the picture and the text are still the ones it was written for: a local picture,
/// an NFO text or a hand edit replaces them and the credit goes with them.
fn artist_credits(
    c: &engine_core::Core,
    v: &ItemView,
) -> (Option<OverviewSource>, Option<PictureCredit>) {
    let state: Option<ArtistProfileState> = c
        .setting_json(&profile_key(v.row.id))
        .and_then(|j| serde_json::from_value(j).ok());
    let Some(state) = state else {
        return (None, None);
    };
    let overview = state
        .overview
        .filter(|o| v.row.overview.as_deref() == Some(o.text.as_str()))
        .map(|o| OverviewSource {
            name: o.name,
            url: o.url,
            license: o.license,
        });
    let own_picture = v
        .images
        .iter()
        .find(|i| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster"));
    let picture = state
        .picture
        .filter(|p| own_picture.is_some_and(|i| i.source == "wikimedia" && i.tag == p.tag))
        .map(|p| PictureCredit {
            author: p.author,
            license: p.license,
            source_url: p.source_url,
        });
    (overview, picture)
}

/// `PUT /music/artists/{id}/follow`: the person follows this artist; a scan that adds an album by
/// the artist then puts a `new_album` notice in their inbox. Following twice changes nothing.
async fn follow_artist(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<FollowState>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.follow_artist(&s, id)).await?;
    Ok(Json(FollowState { following: true }))
}

/// `DELETE /music/artists/{id}/follow`: stops following. Answers the same when they did not.
async fn unfollow_artist(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<FollowState>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.unfollow_artist(&s, id)).await?;
    Ok(Json(FollowState { following: false }))
}

/// `GET /music/follows`: the artists the person follows, the newest follow first (all of them,
/// in one page; a hidden or removed artist is left out).
async fn follows(
    State(st): State<V1State>,
    a: Authed,
) -> Result<Json<MusicPage<ArtistCard>>, ApiError> {
    let s = a.session;
    let items: Vec<ArtistCard> = blocking(&st.core, move |c| c.followed_artists(&s))
        .await?
        .iter()
        .map(artist_card)
        .collect();
    let total = items.len() as u64;
    Ok(Json(page_of(items, total, 0, "followed", Vec::new())))
}

/// Whose page an artist id opens.
pub(crate) enum Who {
    /// An album artist, by the id of their item.
    Artist(Id),
    /// Somebody named only on songs, with those songs.
    Guest { name: String, songs: Vec<ItemView> },
}

/// The person behind an artist id: an album artist, or one a song's tag names ([`people_of`]). A
/// guest who has albums of their own is that album artist.
pub(crate) fn who(c: &Core, s: &Session, id: Id) -> Result<Who, EngineError> {
    match artist_or_name(c, s, id)? {
        Ok(real) => Ok(Who::Artist(real)),
        Err(name) => {
            let songs = engine_api_jellyfin::performing_tracks(c, s, id)?;
            Ok(Who::Guest { name, songs })
        }
    }
}

/// The album artist behind an artist id, or the name of a guest, without reading their songs.
pub(crate) fn artist_or_name(
    c: &Core,
    s: &Session,
    id: Id,
) -> Result<Result<Id, String>, EngineError> {
    match c.item(s, id) {
        Ok(v) if v.row.kind == ItemKind::Artist => return Ok(Ok(id)),
        Ok(_) => return Err(EngineError::NotFound),
        Err(EngineError::NotFound) => {}
        Err(e) => return Err(e),
    }
    let name = engine_api_jellyfin::performing_name(c, s, id)?;
    Ok(match c.real_artist_named(s, &name)? {
        Some(v) => Ok(v.row.id),
        None => Err(name),
    })
}

/// Narrows a list to an artist id. A guest has no item to stand under, so the list names the
/// songs (or the albums of those songs). `false`: nobody goes by that id, the list is empty.
fn under_artist(
    c: &Core,
    s: &Session,
    q: &mut ItemQuery,
    id: Id,
    albums: bool,
) -> Result<bool, EngineError> {
    let songs = match who(c, s, id) {
        Ok(Who::Artist(real)) => {
            q.parent = Some(real);
            return Ok(true);
        }
        Ok(Who::Guest { songs, .. }) => songs,
        Err(EngineError::NotFound) => return Ok(false),
        Err(e) => return Err(e),
    };
    q.parent = None;
    let ids = if albums {
        albums_of(&songs)
    } else {
        songs.iter().map(|t| t.row.id).collect()
    };
    let some = !ids.is_empty();
    q.filter.among = Some(ids);
    Ok(some)
}

/// The albums of some songs, each once.
fn albums_of(songs: &[ItemView]) -> Vec<Id> {
    let mut seen = HashSet::new();
    songs
        .iter()
        .filter_map(|t| t.music.as_ref()?.album.as_ref().map(|a| a.0))
        .filter(|a| seen.insert(*a))
        .collect()
}

/// A guest as a card: no picture of their own, so the cover of an album they are on.
fn guest_card(name: &str, song: Option<&ItemView>, albums: usize, tracks: usize) -> ArtistCard {
    let n = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
    ArtistCard {
        id: engine_api_jellyfin::performing_artist_id(name),
        name: name.to_owned(),
        sort_name: name.to_lowercase(),
        album_count: n(albums),
        track_count: n(tracks),
        cover: song.and_then(|v| track_row(v).cover),
        is_favorite: false,
        added_at: song.map_or(0, |v| v.row.added_at),
        mbid: None,
    }
}

/// The page of a guest: the albums they are on and the songs of theirs the person played.
fn guest_detail(
    c: &Core,
    s: &Session,
    name: &str,
    songs: &[ItemView],
) -> Result<ArtistDetail, EngineError> {
    let ids = albums_of(songs);
    let mut albums = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(200) {
        let q = ItemQuery {
            ids: chunk.to_vec(),
            kinds: vec![ItemKind::Album],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        albums.extend(c.items_ex(s, q, false)?.items);
    }
    albums.sort_by(|a, b| {
        b.row
            .year
            .cmp(&a.row.year)
            .then(a.row.sort_title.cmp(&b.row.sort_title))
    });
    let mut played: Vec<&ItemView> = songs.iter().filter(|t| user_flags(t).1).collect();
    played.sort_by_key(|t| std::cmp::Reverse(user_flags(t).2));
    let top: Vec<Id> = played
        .iter()
        .take(TOP_TRACKS as usize)
        .map(|t| t.row.id)
        .collect();
    Ok(ArtistDetail {
        artist: guest_card(name, songs.first(), albums.len(), songs.len()),
        overview: None,
        overview_source: None,
        picture_credit: None,
        genres: Vec::new(),
        total_duration_ms: songs.iter().filter_map(|t| t.row.runtime_ms).sum(),
        albums: albums.iter().map(album_card).collect(),
        top_tracks: rows_of(c, s, &top)?,
        track_count: songs.len() as u64,
    })
}

async fn artist(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<ArtistDetail>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let id = match who(c, &s, id)? {
                Who::Artist(real) => real,
                Who::Guest { name, songs } => return guest_detail(c, &s, &name, &songs),
            };
            let v = c.item(&s, id)?;
            // The tracks of the artist the person played, most played first (10 at most), and
            // how many tracks there are in all: what `GET /music/tracks?artistId=` counts.
            let tracks_of = ItemQuery {
                parent: Some(id),
                kinds: vec![ItemKind::Track],
                recursive: true,
                ..ItemQuery::default()
            };
            let top = c.items_ex(
                &s,
                ItemQuery {
                    is_played: Some(true),
                    sort: vec![(SortField::PlayCount, SortOrder::Descending)],
                    limit: TOP_TRACKS,
                    ..tracks_of.clone()
                },
                true,
            )?;
            let track_count = c
                .items_ex(
                    &s,
                    ItemQuery {
                        limit: 1,
                        ..tracks_of
                    },
                    false,
                )?
                .total
                .unwrap_or(0);
            let mut albums = fetch_all(
                c,
                &s,
                &ItemQuery {
                    parent: Some(id),
                    kinds: vec![ItemKind::Album],
                    ..ItemQuery::default()
                },
                false,
                2_000,
            )?;
            albums.sort_by(|a, b| {
                b.row
                    .year
                    .cmp(&a.row.year)
                    .then(a.row.sort_title.cmp(&b.row.sort_title))
            });
            let (overview_source, picture_credit) = artist_credits(c, &v);
            Ok(ArtistDetail {
                artist: artist_card(&v),
                overview: v.row.overview.clone(),
                overview_source,
                picture_credit,
                genres: v.genres.clone(),
                total_duration_ms: albums.iter().filter_map(|a| a.row.runtime_ms).sum(),
                albums: albums.iter().map(album_card).collect(),
                top_tracks: top.items.iter().map(track_row).collect(),
                track_count,
            })
        })
        .await?,
    ))
}

/// Most rows of `similar` and `appearsOn`.
const SIMILAR_MAX: usize = 20;
const APPEARS_ON_MAX: usize = 50;

/// `GET /music/artists/{id}/related`: similar artists of the library and the albums of others the
/// artist is on. A guest has neither: no genres to compare, and their page lists every album already.
async fn artist_related(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<ArtistRelated>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let Ok(id) = artist_or_name(c, &s, id)? else {
                return Ok(ArtistRelated::default());
            };
            let similar = c.similar_artists(&s, id, SIMILAR_MAX)?;
            let on = c.appears_on(&s, id, APPEARS_ON_MAX)?;
            Ok(ArtistRelated {
                similar: similar.iter().map(artist_card).collect(),
                appears_on: on.iter().map(album_card).collect(),
            })
        })
        .await?,
    ))
}

// ---- albums ----

async fn albums(
    State(st): State<V1State>,
    a: Authed,
    headers: HeaderMap,
    V1Query(p): V1Query<ListParams>,
) -> Result<Json<MusicPage<AlbumCard>>, ApiError> {
    let de = wants_german(&headers);
    let sorts = album_sorts(de);
    let sort = sort_id(p.sort.as_deref(), "newest", &sorts)?;
    let (mut q, start, limit) = p.query(ItemKind::Album)?;
    q.parent = p.artist_id;
    let s = a.session;
    let (items, total) = blocking(&st.core, move |c| {
        let cut = |all: Vec<ItemView>| {
            let total = all.len() as u64;
            let items = all
                .iter()
                .skip(start as usize)
                .take(limit as usize)
                .map(album_card)
                .collect::<Vec<_>>();
            (items, total)
        };
        if let Some(artist) = q.parent
            && !under_artist(c, &s, &mut q, artist, true)?
        {
            return Ok((Vec::new(), 0));
        }
        match sort {
            "recent" => {
                let lib = q.library;
                let mut all = albums_by_play(c, &s, lib)?;
                // The filters still hold: keep what the plain query also finds.
                if q.search.is_some()
                    || !q.genres.is_empty()
                    || !q.years.is_empty()
                    || q.parent.is_some()
                    || q.filter.among.is_some()
                    || q.is_favorite.is_some()
                {
                    let mut all_q = q.clone();
                    all_q.sort = Vec::new();
                    let keep: HashSet<Id> = fetch_all(c, &s, &all_q, false, SORT_CAP)?
                        .iter()
                        .map(|v| v.row.id)
                        .collect();
                    all.retain(|v| keep.contains(&v.row.id));
                }
                return Ok(cut(all));
            }
            "artist" => {
                let mut all = fetch_all(c, &s, &q, false, SORT_CAP)?;
                let artist = |v: &ItemView| {
                    v.music
                        .as_ref()
                        .and_then(|m| m.artist.as_ref())
                        .map(|a| a.1.to_lowercase())
                        .unwrap_or_default()
                };
                all.sort_by(|a, b| {
                    (artist(a), &a.row.sort_title).cmp(&(artist(b), &b.row.sort_title))
                });
                return Ok(cut(all));
            }
            "year" => {
                // The release year, newest first (the store has no year sort).
                let mut all = fetch_all(c, &s, &q, false, SORT_CAP)?;
                all.sort_by(|a, b| {
                    b.row
                        .year
                        .cmp(&a.row.year)
                        .then(a.row.sort_title.cmp(&b.row.sort_title))
                });
                return Ok(cut(all));
            }
            "alpha" => q.sort = vec![(SortField::SortName, SortOrder::Ascending)],
            _ => q.sort = vec![(SortField::DateCreated, SortOrder::Descending)],
        }
        let page = c.items_ex(&s, q, false)?;
        Ok((
            page.items.iter().map(album_card).collect::<Vec<_>>(),
            page.total.unwrap_or(0),
        ))
    })
    .await?;
    Ok(Json(page_of(items, total, start, sort, sorts)))
}

async fn album(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<AlbumDetail>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let v = c.item(&s, id)?;
            if v.row.kind != ItemKind::Album {
                return Err(EngineError::NotFound);
            }
            let mut views = fetch_all(
                c,
                &s,
                &ItemQuery {
                    parent: Some(id),
                    kinds: vec![ItemKind::Track],
                    ..ItemQuery::default()
                },
                true,
                2_000,
            )?;
            views.sort_by_key(|t| {
                let n = t.row.numbers.unwrap_or_default();
                (
                    n.season.unwrap_or(1),
                    n.episode.unwrap_or(0),
                    t.row.sort_title.clone(),
                )
            });
            let rows: Vec<TrackRow> = views.iter().map(track_row).collect();
            let mut discs: Vec<Disc> = Vec::new();
            for t in &rows {
                match discs.iter_mut().find(|d| d.number == t.disc_number) {
                    Some(d) => {
                        d.track_count += 1;
                        d.duration_ms += t.duration_ms.unwrap_or(0);
                    }
                    None => discs.push(Disc {
                        number: t.disc_number,
                        track_count: 1,
                        duration_ms: t.duration_ms.unwrap_or(0),
                    }),
                }
            }
            let total: i64 = rows.iter().filter_map(|t| t.duration_ms).sum();
            let lossless = !rows.is_empty()
                && rows
                    .iter()
                    .all(|t| t.format.as_ref().is_some_and(|f| f.lossless));
            let mut card = album_card(&v);
            card.duration_ms = Some(total).filter(|t| *t > 0).or(card.duration_ms);
            Ok(AlbumDetail {
                album: card,
                overview: v.row.overview.clone(),
                genres: v.genres.clone(),
                disc_count: u32::try_from(discs.len()).unwrap_or(u32::MAX),
                track_count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
                total_duration_ms: total,
                lossless,
                discs,
                tracks: rows,
            })
        })
        .await?,
    ))
}

// ---- tracks ----

async fn tracks(
    State(st): State<V1State>,
    a: Authed,
    headers: HeaderMap,
    V1Query(mut p): V1Query<ListParams>,
) -> Result<Json<MusicPage<TrackRow>>, ApiError> {
    let de = wants_german(&headers);
    let sorts = track_sorts(de);
    // The favourites list reads newest favourite first unless the client names a sort.
    let default_sort = if p.favorite == Some(true) {
        "liked"
    } else {
        "alpha"
    };
    let sort = match p.sort.as_deref() {
        Some(RANDOM) => RANDOM,
        given => sort_id(given, default_sort, &sorts)?,
    };
    let mut shuffle = 0;
    if sort == RANDOM {
        let (at, kept) = random_cursor(p.cursor.take())?;
        p.cursor = at;
        shuffle = match (kept, p.seed.as_deref().filter(|t| !t.is_empty())) {
            (Some(seed), _) => seed,
            (None, Some(text)) => seed_of(&a.session, text),
            (None, None) if start_of(p.cursor.as_deref())? > 0 => {
                return Err(invalid("cursor is not valid"));
            }
            (None, None) => rand::random(),
        };
    }
    // `ids`: exactly these tracks, in this order; the other filters and the sort do not apply.
    if let Some(list) = p.ids.as_deref().filter(|l| !l.trim().is_empty()) {
        let ids = id_list(list, IDS_MAX)?;
        let s = a.session;
        let items = blocking(&st.core, move |c| rows_of(c, &s, &ids)).await?;
        let total = items.len() as u64;
        return Ok(Json(page_of(items, total, 0, sort, sorts)));
    }
    let (mut q, start, limit) = p.query(ItemKind::Track)?;
    q.parent = p.album_id;
    if let (None, Some(artist)) = (p.album_id, p.artist_id) {
        let s = a.session.clone();
        let (narrowed, some) = blocking(&st.core, move |c| {
            let some = under_artist(c, &s, &mut q, artist, false)?;
            Ok((q, some))
        })
        .await?;
        if !some {
            return Ok(Json(page_of(Vec::new(), 0, start, sort, sorts)));
        }
        q = narrowed;
    }
    match sort {
        RANDOM => q.sort = vec![(SortField::Shuffle(shuffle), SortOrder::Ascending)],
        "newest" => q.sort = vec![(SortField::DateCreated, SortOrder::Descending)],
        "liked" => {
            q.is_favorite = Some(true);
            q.sort = vec![(SortField::DateFavorited, SortOrder::Descending)];
        }
        "recent" => {
            q.is_played = Some(true);
            q.sort = vec![(SortField::DatePlayed, SortOrder::Descending)];
        }
        "played" => {
            q.is_played = Some(true);
            q.sort = vec![(SortField::PlayCount, SortOrder::Descending)];
        }
        "album" => {
            let s = a.session;
            let (items, total) =
                blocking(&st.core, move |c| tracks_by_album(c, &s, &q, start, limit)).await?;
            return Ok(Json(page_of(items, total, start, sort, sorts)));
        }
        // One album reads in disc and track order, anything else by title.
        _ if p.album_id.is_some() => {
            q.sort = vec![
                (SortField::TrackNumber, SortOrder::Ascending),
                (SortField::SortName, SortOrder::Ascending),
            ];
        }
        _ => q.sort = vec![(SortField::SortName, SortOrder::Ascending)],
    }
    let s = a.session;
    let page = blocking(&st.core, move |c| c.items_ex(&s, q, true)).await?;
    let total = page.total.unwrap_or(0);
    let items = page.items.iter().map(track_row).collect();
    let mut page = page_of(items, total, start, sort, sorts);
    if sort == RANDOM {
        page.next_cursor = page.next_cursor.map(|c| format!("{c}r{shuffle:x}"));
    }
    Ok(Json(page))
}

/// The tracks of a query in the order an artist's catalogue reads: album year newest first, then the
/// album's sort title, disc, track number (a track without an album last). The store has no such
/// sort, so the rows are read (up to `SORT_CAP`) and ordered here, like the album `year` sort.
fn tracks_by_album(
    c: &Core,
    s: &Session,
    q: &ItemQuery,
    start: u32,
    limit: u32,
) -> Result<(Vec<TrackRow>, u64), EngineError> {
    let mut all = fetch_all(c, s, q, true, SORT_CAP)?;
    let album_ids: Vec<Id> = {
        let mut seen = HashSet::new();
        all.iter()
            .filter_map(|t| t.music.as_ref()?.album.as_ref().map(|a| a.0))
            .filter(|id| seen.insert(*id))
            .collect()
    };
    let mut albums: HashMap<Id, (Option<i32>, String)> = HashMap::new();
    for chunk in album_ids.chunks(200) {
        for v in c
            .items_ex(
                s,
                ItemQuery {
                    ids: chunk.to_vec(),
                    kinds: vec![ItemKind::Album],
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                },
                false,
            )?
            .items
        {
            albums.insert(v.row.id, (v.row.year, v.row.sort_title.clone()));
        }
    }
    let key = |t: &ItemView| {
        let album = t
            .music
            .as_ref()
            .and_then(|m| m.album.as_ref())
            .and_then(|a| albums.get(&a.0));
        let n = t.row.numbers.unwrap_or_default();
        (
            std::cmp::Reverse(album.and_then(|a| a.0)),
            album.map(|a| a.1.clone()).unwrap_or_default(),
            n.season.unwrap_or(1),
            n.episode.unwrap_or(0),
            t.row.sort_title.clone(),
        )
    };
    all.sort_by_cached_key(key);
    let total = all.len() as u64;
    let items = all
        .iter()
        .skip(start as usize)
        .take(limit as usize)
        .map(track_row)
        .collect();
    Ok((items, total))
}

async fn track(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<TrackDetail>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let v = c.item(&s, id)?;
            if v.row.kind != ItemKind::Track {
                return Err(EngineError::NotFound);
            }
            let m = v.music.clone().unwrap_or_default();
            let album = match m.album {
                Some((aid, _)) => c.item(&s, aid).ok().map(|a| album_card(&a)),
                None => None,
            };
            let artist = match m.artist {
                Some((rid, _)) => c.item(&s, rid).ok().map(|a| artist_card(&a)),
                None => None,
            };
            Ok(TrackDetail {
                track: track_row(&v),
                album,
                artist,
                genres: v.genres.clone(),
            })
        })
        .await?,
    ))
}

// ---- lyrics ----

/// `GET /music/tracks/{id}/lyrics`: from a sidecar (`.lrc`, `.elrc`, `.txt`) next to the file,
/// else the lyrics in its tags; the one parser in `engine_core::lyrics` that the Jellyfin and
/// OpenSubsonic routes use too.
async fn lyrics(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Lyrics>, ApiError> {
    let s = a.session;
    let text = blocking(&st.core, move |c| {
        let v = c.item(&s, id)?;
        if v.row.kind != ItemKind::Track {
            return Err(EngineError::NotFound);
        }
        c.lyrics(&s, id)
    })
    .await?;
    let (synced, lines) = text.map_or((false, Vec::new()), |l| {
        (
            l.synced,
            l.lines
                .into_iter()
                .map(|x| LyricLine {
                    start_ms: x.start_ms,
                    text: x.text,
                })
                .collect(),
        )
    });
    Ok(Json(Lyrics {
        track_id: id,
        synced,
        lines,
    }))
}

// ---- genres and search ----

#[derive(Deserialize, Default)]
struct GenreParams {
    q: Option<String>,
}

#[derive(Serialize)]
struct Genres {
    genres: Vec<String>,
}

async fn genres(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<GenreParams>,
) -> Result<Json<Genres>, ApiError> {
    let term = check_text(&p.q)?.map(|t| t.to_lowercase());
    let s = a.session;
    let mut names = blocking(&st.core, move |c| {
        Ok(c.genres(
            &s,
            ItemQuery {
                kinds: vec![ItemKind::Track],
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            },
        )?
        .items)
    })
    .await?;
    names.retain(|n| term.as_ref().is_none_or(|t| n.to_lowercase().contains(t)));
    Ok(Json(Genres { genres: names }))
}

#[derive(Deserialize, Default)]
struct SearchParams {
    q: Option<String>,
    limit: Option<u32>,
}

async fn search(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<SearchParams>,
) -> Result<Json<SearchFound>, ApiError> {
    let Some(text) = check_text(&p.q)? else {
        return Err(invalid("q is required"));
    };
    let limit = p.limit.unwrap_or(10).clamp(1, 50);
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let search = TitleSearch::new(&text);
            let lists = audio_playlists(c, &s)?;
            let most = limit as usize;
            let look = |typos: bool| -> Result<SearchFound, EngineError> {
                let find = |kind: ItemKind, sources: bool| {
                    c.find_titles(&s, &[kind], &search, typos, most, sources)
                };
                let mut named: Vec<(u32, &Playlist)> = lists
                    .iter()
                    .filter_map(|pl| Some((search.name(&pl.name, typos)?, pl)))
                    .collect();
                named.sort_by_key(|(n, _)| *n);
                let named: Vec<&Playlist> = named.into_iter().take(most).map(|n| n.1).collect();
                let playlists = playlist_cards(c, &s, &named)?;
                let mut artists: Vec<ArtistCard> = find(ItemKind::Artist, false)?
                    .iter()
                    .map(artist_card)
                    .collect();
                // People named only on songs come after the ones with albums.
                let room = most.saturating_sub(artists.len());
                for (name, song) in c.guests_matching(&s, &text, room)? {
                    artists.push(guest_card(&name, Some(&song), 0, 0));
                }
                Ok(SearchFound {
                    playlists,
                    artists,
                    albums: find(ItemKind::Album, false)?
                        .iter()
                        .map(album_card)
                        .collect(),
                    tracks: find(ItemKind::Track, true)?.iter().map(track_row).collect(),
                })
            };
            let found = look(false)?;
            let nothing = found.playlists.is_empty()
                && found.artists.is_empty()
                && found.albums.is_empty()
                && found.tracks.is_empty();
            // Only when nothing at all is written like this: a guess never stands beside a hit.
            if nothing && search.may_be_misspelled() {
                return look(true);
            }
            Ok(found)
        })
        .await?,
    ))
}

// ---- the queue ----

/// The visible tracks of `ids` by id; what is hidden or gone is left out.
pub(crate) fn rows_map(
    c: &Core,
    s: &Session,
    ids: &[Id],
) -> Result<HashMap<Id, TrackRow>, EngineError> {
    let mut found = HashMap::new();
    for chunk in ids.chunks(200) {
        let page = c.items_ex(
            s,
            ItemQuery {
                ids: chunk.to_vec(),
                kinds: vec![ItemKind::Track],
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            },
            true,
        )?;
        for v in &page.items {
            found.insert(v.row.id, track_row(v));
        }
    }
    Ok(found)
}

/// The visible tracks of `ids`, in the order given; what is hidden or gone is left out.
fn rows_of(c: &Core, s: &Session, ids: &[Id]) -> Result<Vec<TrackRow>, EngineError> {
    let found = rows_map(c, s, ids)?;
    Ok(ids.iter().filter_map(|id| found.get(id).cloned()).collect())
}

#[derive(Deserialize)]
struct QueueParams {
    /// `false`: the answer to a change leaves `tracks` empty.
    tracks: Option<bool>,
}

fn queue_view(
    c: &Core,
    s: &Session,
    q: MusicQueue,
    tracks: Option<bool>,
) -> Result<QueueView, EngineError> {
    let tracks = if tracks == Some(false) {
        Vec::new()
    } else {
        rows_of(c, s, &q.track_ids)?
    };
    Ok(QueueView {
        current_track_id: q.track_ids.get(q.index).copied(),
        track_ids: q.track_ids,
        index: q.index,
        position_ms: q.position_ms,
        shuffle: q.shuffle,
        repeat: match q.repeat {
            Repeat::Off => WireRepeat::Off,
            Repeat::All => WireRepeat::All,
            Repeat::One => WireRepeat::One,
        },
        updated_at: q.updated_at,
        tracks,
    })
}

async fn queue_get(State(st): State<V1State>, a: Authed) -> Result<Json<QueueView>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let q = c.music_queue(&s)?;
            queue_view(c, &s, q, None)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueBody {
    track_ids: Vec<Id>,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    position_ms: i64,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    repeat: Repeat,
}

/// Replaces the whole queue.
async fn queue_put(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<QueueParams>,
    V1Json(b): V1Json<QueueBody>,
) -> Result<Json<QueueView>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let q = c.set_music_queue(
                &s,
                MusicQueue {
                    track_ids: b.track_ids,
                    index: b.index,
                    position_ms: b.position_ms,
                    shuffle: b.shuffle,
                    repeat: b.repeat,
                    updated_at: 0,
                },
            )?;
            queue_view(c, &s, q, p.tracks)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuePatch {
    index: Option<usize>,
    position_ms: Option<i64>,
    shuffle: Option<bool>,
    repeat: Option<Repeat>,
}

/// Changes the place and the shuffle and repeat state; the tracks stay.
async fn queue_patch(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<QueueParams>,
    V1Json(b): V1Json<QueuePatch>,
) -> Result<Json<QueueView>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let q = c.edit_music_queue(&s, |q| {
                if let Some(i) = b.index {
                    if i >= q.track_ids.len().max(1) {
                        return Err(EngineError::invalid("index", "past the end of the queue"));
                    }
                    if i != q.index && b.position_ms.is_none() {
                        q.position_ms = 0;
                    }
                    q.index = i;
                }
                if let Some(p) = b.position_ms {
                    q.position_ms = p;
                }
                if let Some(v) = b.shuffle {
                    q.shuffle = v;
                }
                if let Some(v) = b.repeat {
                    q.repeat = v;
                }
                Ok(())
            })?;
            queue_view(c, &s, q, p.tracks)
        })
        .await?,
    ))
}

async fn queue_delete(
    State(st): State<V1State>,
    a: Authed,
) -> Result<axum::http::StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.clear_music_queue(&s)).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppendBody {
    track_ids: Vec<Id>,
    /// Right after the current track instead of at the end.
    #[serde(default)]
    next: bool,
}

async fn queue_append(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<QueueParams>,
    V1Json(b): V1Json<AppendBody>,
) -> Result<Json<QueueView>, ApiError> {
    if b.track_ids.is_empty() {
        return Err(invalid("trackIds is empty"));
    }
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let q = c.append_music_queue(&s, b.track_ids, b.next)?;
            queue_view(c, &s, q, p.tracks)
        })
        .await?,
    ))
}

// ---- the audio play plan ----

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PlanBody {
    /// What the browser plays; without it a common browser profile is assumed (`assumedCapabilities`).
    capabilities: Option<p::Capabilities>,
    capabilities_id: Option<String>,
    file_id: Option<Id>,
    start_ms: Option<i64>,
}

/// What a current browser plays when it did not say (Chrome, Firefox, Safari: the common ground).
fn common_browser() -> p::Capabilities {
    p::Capabilities {
        containers: ["mp3", "mp4", "m4a", "aac", "flac", "ogg", "wav", "webm"]
            .map(str::to_owned)
            .to_vec(),
        audio_codecs: [
            "mp3",
            "aac",
            "flac",
            "opus",
            "vorbis",
            "pcm_s16le",
            "pcm_s24le",
        ]
        .map(str::to_owned)
        .to_vec(),
        ..p::Capabilities::default()
    }
    .normalised()
}

/// Container names ffprobe may give for an audio file, plus its extension, with the families that
/// browsers list under one name (`m4a` = `mp4`, `oga`/`opus` = `ogg`).
fn container_words(container: &str, ext: &str) -> Vec<String> {
    let mut out: Vec<String> = container
        .split(',')
        .map(|w| w.trim().to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if !ext.is_empty() {
        out.push(ext.to_owned());
    }
    let any = |out: &Vec<String>, names: &[&str]| out.iter().any(|w| names.contains(&w.as_str()));
    if any(&out, &["mov", "mp4", "m4a", "m4b", "3gp"]) {
        out.extend(["mp4", "m4a"].map(str::to_owned));
    }
    if any(&out, &["ogg", "oga", "opus"]) {
        out.extend(["ogg", "oga"].map(str::to_owned));
    }
    if any(&out, &["matroska"]) {
        out.push("mkv".to_owned());
        if ext == "webm" {
            out.push("webm".to_owned());
        }
    }
    out
}

/// A codec as a browser lists it (`pcm_s16le` is WAV audio).
fn codec_listed(codec: &str, caps: &p::Capabilities) -> bool {
    let c = codec.to_ascii_lowercase();
    let has = |n: &str| caps.audio_codecs.iter().any(|k| k == n);
    has(&c) || (c.starts_with("pcm_") && has("pcm"))
}

struct Verdict {
    reasons: Vec<p::Reason>,
    playable: bool,
}

/// The audio twin of the video Direct Play rule (`DirectPlayDecider`): the container and the
/// codec must be in the browser's lists. A bitrate over the line's cap is named but does not stop a
/// file that plays (music has no lower rate to fall back to). Music is never converted, so every
/// "no" also carries `no_transcoder`.
fn decide_audio(
    container: &str,
    ext: &str,
    codec: Option<&str>,
    bitrate: Option<i64>,
    caps: &p::Capabilities,
    probed: bool,
) -> Verdict {
    let mut reasons = Vec::new();
    let mut playable = true;
    if !probed {
        reasons.push(p::Reason::NotProbed);
        playable = caps.containers.iter().any(|c| c == ext);
        if !playable {
            reasons.push(p::Reason::ContainerUnsupported);
        }
    } else {
        let words = container_words(container, ext);
        if !words.iter().any(|w| caps.containers.contains(w)) {
            reasons.push(p::Reason::ContainerUnsupported);
            playable = false;
        }
        if !codec.is_some_and(|c| codec_listed(c, caps)) {
            reasons.push(p::Reason::AudioCodecUnsupported);
            playable = false;
        }
    }
    if let (Some(max), Some(b)) = (caps.max_bitrate, bitrate)
        && b > 0
        && b as u64 > max
    {
        reasons.push(p::Reason::BitrateTooHigh);
    }
    if !playable {
        reasons.push(p::Reason::NoTranscoder);
    }
    Verdict { reasons, playable }
}

fn not_playable_text(codec: Option<&str>, container: &str) -> (String, &'static str) {
    let what = codec
        .map(str::to_ascii_uppercase)
        .filter(|c| !c.is_empty())
        .or_else(|| (!container.is_empty()).then(|| container.to_ascii_uppercase()))
        .unwrap_or_else(|| "This format".to_owned());
    (
        format!(
            "This browser cannot play {what}. Swiftly does not convert music, so open the track in a Swiftly app or another player."
        ),
        "music.format_not_playable",
    )
}

async fn plan(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<PlanBody>,
) -> Result<Json<AudioPlan>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let row = c.item(&s, id)?;
            if row.row.kind != ItemKind::Track {
                return Err(EngineError::invalid("itemId", "not a track"));
            }
            let (caps_id, caps, assumed) = match (b.capabilities, b.capabilities_id.as_deref()) {
                (Some(inline), _) => {
                    let id = c.register_capabilities(s.user.id, inline);
                    let caps = c.capabilities(s.user.id, &id)?;
                    (Some(id), (*caps).clone(), false)
                }
                (None, Some(known)) => (
                    Some(known.to_owned()),
                    (*c.capabilities(s.user.id, known)?).clone(),
                    false,
                ),
                (None, None) => (None, common_browser(), true),
            };
            let grant = c.prepare_play(&s, id, b.file_id)?;
            let src = row
                .sources
                .iter()
                .find(|v| v.file.id == grant.session.file)
                .or(row.sources.first())
                .ok_or(EngineError::NotFound)?;
            let info = src.info.as_ref();
            let audio = info.and_then(|i| {
                i.streams
                    .iter()
                    .find(|st| st.kind == Some(StreamKind::Audio))
            });
            let codec = audio.and_then(|a| a.codec.clone());
            let container = info.map(|i| i.container.clone()).unwrap_or_default();
            let ext = src
                .file
                .name
                .rsplit_once('.')
                .map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
            let bitrate = info.and_then(|i| i.bitrate);
            let v = decide_audio(
                &container,
                &ext,
                codec.as_deref(),
                bitrate,
                &caps,
                info.is_some(),
            );
            let (message, message_key) = if v.playable {
                (None, None)
            } else {
                let (m, k) = not_playable_text(codec.as_deref(), &container);
                (Some(m), Some(k.to_owned()))
            };
            Ok(AudioPlan {
                track_id: id,
                url: v.playable.then(|| {
                    format!(
                        "/swiftly/v1/play/{}/file?sig={}",
                        grant.session.id, grant.sig
                    )
                }),
                play_session_id: grant.session.id.clone(),
                file_id: grant.session.file,
                method: if v.playable {
                    p::PlayMethod::DirectPlay
                } else {
                    p::PlayMethod::NeedsPlayer
                },
                can_play_in_browser: v.playable,
                reasons: v.reasons,
                expires_at: grant.session.expires_at,
                supports_range: true,
                mime: mime_of(&container, &ext, codec.as_deref()).to_owned(),
                lossless: codec.as_deref().is_some_and(is_lossless),
                gain_db: info
                    .and_then(|i| i.tags.as_ref())
                    .and_then(|t| t.gain)
                    .and_then(|g| g.track_db),
                bitrate_kbps: bitrate
                    .or_else(|| audio.and_then(|a| a.bit_rate))
                    .and_then(|b| u32::try_from(b / 1000).ok()),
                sample_rate_hz: audio.and_then(|a| a.sample_rate),
                channels: audio.and_then(|a| a.channels),
                duration_ms: info.and_then(|i| i.duration_ms).or(row.row.runtime_ms),
                size_bytes: src.file.size,
                start_ms: b.start_ms.unwrap_or(0).max(0),
                assumed_capabilities: assumed,
                capabilities_id: caps_id,
                message,
                message_key,
                codec,
                container,
            })
        })
        .await?,
    ))
}

// ---- "Neu erschienen" ----

#[derive(Deserialize, Default)]
struct NewParams {
    days: Option<u32>,
    limit: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewReleaseRow {
    /// The row's heading in the asker's language.
    pub(crate) title: String,
    /// The catalog is switched off (`SWIFTLY_MUSICBRAINZ=off`) or not reachable at all.
    pub(crate) available: bool,
    /// Only a part of the artists could be asked this time (MusicBrainz is slow or busy).
    pub(crate) partial: bool,
    pub(crate) since: String,
    pub(crate) items: Vec<MusicNewRelease>,
    /// MusicBrainz is throttling and nothing is cached: the row is empty for now, ask again after this many seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retry_after_secs: Option<u64>,
}

/// `YYYY-MM-DD` of a unix-ms time (UTC).
pub(crate) fn ymd(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Albums, EPs and singles that artists of the library put out lately and the library does not
/// hold yet. From MusicBrainz, paced by the one server-wide limiter and cached for hours.
async fn new_releases(
    State(st): State<V1State>,
    a: Authed,
    headers: HeaderMap,
    cat: Option<Extension<std::sync::Arc<dyn NewReleaseCatalog>>>,
    V1Query(p): V1Query<NewParams>,
) -> Result<Json<NewReleaseRow>, ApiError> {
    let de = wants_german(&headers);
    let days = i64::from(p.days.unwrap_or(90).clamp(7, 365));
    let limit = p.limit.unwrap_or(20).clamp(1, 50) as usize;
    let cat = cat.map(|Extension(c)| c);
    new_release_row(&st, a.session, cat, de, days, limit)
        .await
        .map(Json)
}

/// The "Neu erschienen" row for one user; the discover rows of the requests reuse it.
pub(crate) async fn new_release_row(
    st: &V1State,
    s: engine_core::Session,
    cat: Option<std::sync::Arc<dyn NewReleaseCatalog>>,
    de: bool,
    days: i64,
    limit: usize,
) -> Result<NewReleaseRow, ApiError> {
    let (now, artists, owned) = blocking(&st.core, move |c| {
        let artists = fetch_all(
            c,
            &s,
            &ItemQuery {
                kinds: vec![ItemKind::Artist],
                recursive: true,
                sort: vec![(SortField::DateCreated, SortOrder::Descending)],
                ..ItemQuery::default()
            },
            false,
            NEW_ARTISTS * 4,
        )?;
        let ids: Vec<String> = artists
            .iter()
            .filter_map(|v| mbid_of(v, Provider::MusicBrainzArtist))
            .map(|i| i.to_ascii_lowercase())
            .take(NEW_ARTISTS)
            .collect();
        let owned: HashSet<String> = if ids.is_empty() {
            HashSet::new()
        } else {
            fetch_all(
                c,
                &s,
                &ItemQuery {
                    kinds: vec![ItemKind::Album],
                    recursive: true,
                    ..ItemQuery::default()
                },
                false,
                SORT_CAP,
            )?
            .iter()
            .filter_map(|v| mbid_of(v, Provider::MusicBrainzReleaseGroup))
            .map(|i| i.to_ascii_lowercase())
            .collect()
        };
        Ok((c.now(), ids, owned))
    })
    .await?;
    let today = ymd(now);
    let since = ymd(now - days * 86_400_000);
    let title = if de { "Neu erschienen" } else { "New releases" }.to_owned();
    let mut row = NewReleaseRow {
        title,
        available: cat.is_some(),
        partial: false,
        since: since.clone(),
        items: Vec::new(),
        retry_after_secs: None,
    };
    let Some(cat) = cat else {
        return Ok(row);
    };
    let mut first_error = None;
    let mut asked = 0usize;
    for batch in artists.chunks(NEW_RELEASE_BATCH) {
        match cat.recent(batch.to_vec(), since.clone()).await {
            Ok(found) => {
                asked += 1;
                row.items.extend(found);
            }
            Err(e) => {
                first_error.get_or_insert(e);
                row.partial = true;
                break;
            }
        }
    }
    if asked == 0
        && let Some(e) = first_error
    {
        // A throttled catalog is no error for the browser (a red 429 in the console): an empty row with a hint to ask again.
        return match e {
            EngineError::Busy { retry_after } | EngineError::Overloaded { retry_after } => {
                row.retry_after_secs = Some(retry_after.as_secs().max(1));
                Ok(row)
            }
            e => Err(ApiError(e)),
        };
    }
    row.items
        .retain(|r| r.released_on <= today && !owned.contains(&r.mbid));
    row.items.sort_by(|a, b| {
        b.released_on
            .cmp(&a.released_on)
            .then(a.title.cmp(&b.title))
    });
    row.items.truncate(limit);
    Ok(row)
}

/// One artist of "Beliebte Künstler".
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopArtistTile {
    pub(crate) mbid: String,
    pub(crate) name: String,
    pub(crate) listen_count: u64,
    /// The library already holds this artist (matched by MusicBrainz id).
    pub(crate) in_library: bool,
    /// The library's own picture of that artist (the normal image route).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cover: Option<Cover>,
    /// An artist the library does not hold: the engine's own picture route (204 = no picture).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) picture_url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopArtistRow {
    pub(crate) title: String,
    /// False when the row does not exist for this viewer (switched off, no right, no source).
    pub(crate) available: bool,
    pub(crate) items: Vec<TopArtistTile>,
}

impl TopArtistRow {
    pub(crate) fn none(de: bool) -> Self {
        TopArtistRow {
            title: if de {
                "Beliebte Künstler"
            } else {
                "Popular artists"
            }
            .to_owned(),
            available: false,
            items: Vec::new(),
        }
    }
}

/// The sitewide top artists, each marked when the library holds it. A source that fails leaves the
/// row empty: no error ever reaches the page.
pub(crate) async fn top_artist_row(
    st: &V1State,
    s: Session,
    top: Option<std::sync::Arc<dyn TopArtistCatalog>>,
    de: bool,
    limit: usize,
) -> TopArtistRow {
    let mut row = TopArtistRow::none(de);
    let Some(top) = top.filter(|_| !crate::music_world::has_age_limit(&s)) else {
        return row;
    };
    row.available = true;
    let Ok(found) = top.top().await else {
        return row;
    };
    if found.is_empty() {
        return row;
    }
    let owned: HashMap<String, Option<Cover>> = blocking(&st.core, move |c| {
        Ok(fetch_all(
            c,
            &s,
            &ItemQuery {
                kinds: vec![ItemKind::Artist],
                recursive: true,
                ..ItemQuery::default()
            },
            false,
            SORT_CAP,
        )?
        .iter()
        .filter_map(|v| {
            mbid_of(v, Provider::MusicBrainzArtist)
                .map(|i| (i.to_ascii_lowercase(), first_cover(v.row.id, v)))
        })
        .collect())
    })
    .await
    .unwrap_or_default();
    row.items = found
        .into_iter()
        .take(limit)
        .map(|a| TopArtistTile {
            in_library: owned.contains_key(&a.mbid),
            cover: owned.get(&a.mbid).cloned().flatten(),
            picture_url: (!owned.contains_key(&a.mbid))
                .then(|| format!("/swiftly/v1/music/artist-picture/{}", a.mbid)),
            mbid: a.mbid,
            name: a.name,
            listen_count: a.listen_count,
        })
        .collect();
    row
}

/// Which MusicBrainz entity a cover belongs to.
#[derive(Deserialize)]
enum CoverKind {
    #[serde(rename = "release")]
    Release,
    #[serde(rename = "release-group")]
    ReleaseGroup,
}

/// A MusicBrainz id: 36 characters, hex digits and dashes only.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct MbId(String);

impl TryFrom<String> for MbId {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            Ok(MbId(s))
        } else {
            Err("not a MusicBrainz id")
        }
    }
}

#[derive(Deserialize)]
struct CoverParams {
    size: Option<u16>,
}

/// `GET /music/cover/{kind}/{mbid}?size=250|500`: the front cover of a MusicBrainz release
/// (`kind` `release`) or release group (`release-group`), fetched by the engine from the cover
/// archive and kept on disk. Only an id is taken, never an address. 204 when there is no cover.
async fn music_cover(
    _a: Authed,
    src: Option<Extension<std::sync::Arc<dyn CoverSource>>>,
    V1Path((kind, MbId(mbid))): V1Path<(CoverKind, MbId)>,
    V1Query(q): V1Query<CoverParams>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let release_group = matches!(kind, CoverKind::ReleaseGroup);
    let Some(Extension(src)) = src else {
        return Err(ApiError(EngineError::NotFound));
    };
    let size = if q.size == Some(500) { 500 } else { 250 };
    let Some(cover) = src
        .cover(release_group, mbid, size)
        .await
        .map_err(ApiError)?
    else {
        // No cover is nothing to complain about: 204 makes the picture's own placeholder show without a failing request.
        return Ok(axum::http::StatusCode::NO_CONTENT.into_response());
    };
    let mut res = (
        [
            (axum::http::header::CONTENT_TYPE, cover.content_type),
            // Private: the route needs a sign-in. A day is short enough for a new cover to show.
            (axum::http::header::CACHE_CONTROL, "private, max-age=86400"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        cover.bytes,
    )
        .into_response();
    res.extensions_mut().insert(crate::mw::KeepCache);
    Ok(res)
}

/// `GET /music/artist-picture/{mbid}`: a picture of a chart artist the library does not hold,
/// found and kept by the engine (MusicBrainz, Wikidata, Wikimedia Commons). Only an id is taken.
/// 204 when there is no picture; the tile then shows its letter.
async fn music_artist_picture(
    _a: Authed,
    src: Option<Extension<std::sync::Arc<dyn ArtistPictureSource>>>,
    V1Path(MbId(mbid)): V1Path<MbId>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let Some(Extension(src)) = src else {
        return Err(ApiError(EngineError::NotFound));
    };
    // A failure that may pass is no error for the page either: the letter shows, and the next visit asks again.
    let Ok(Some(img)) = src.picture(mbid).await else {
        return Ok(axum::http::StatusCode::NO_CONTENT.into_response());
    };
    Ok(picture(img))
}

/// A picture the engine fetched itself, kept by the browser for a day.
pub(crate) fn picture(img: CoverImage) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut res = (
        [
            (axum::http::header::CONTENT_TYPE, img.content_type),
            (axum::http::header::CACHE_CONTROL, "private, max-age=86400"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        img.bytes,
    )
        .into_response();
    res.extensions_mut().insert(crate::mw::KeepCache);
    res
}

// ---- playlists ----

/// The person's audio playlists, A to Z (the store's order). The cards count the songs themselves.
fn audio_playlists(c: &Core, s: &Session) -> Result<Vec<Playlist>, EngineError> {
    Ok(c.playlists_uncounted(s)?
        .into_iter()
        .filter(|p| p.media == PlaylistMedia::Audio)
        .collect())
}

/// Tracks by id. `with_sources`: what [`TrackRow::format`] is read from, only needed for rows.
fn tracks_by_id(
    c: &Core,
    s: &Session,
    ids: &[Id],
    with_sources: bool,
) -> Result<HashMap<Id, ItemView>, EngineError> {
    let mut found: HashMap<Id, ItemView> = HashMap::new();
    for chunk in ids.chunks(200) {
        let q = ItemQuery {
            ids: chunk.to_vec(),
            kinds: vec![ItemKind::Track],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let some = c.items_ex(s, q, with_sources)?.items;
        found.extend(some.into_iter().map(|v| (v.row.id, v)));
    }
    Ok(found)
}

/// The entries of a playlist the person sees as tracks, in playlist order: the entry id and the
/// track. Entries of hidden or missing items are left out.
fn playlist_tracks(c: &Core, s: &Session, id: Id) -> Result<Vec<(Id, SongFacts)>, EngineError> {
    Ok(tracks_of_playlists(c, s, &[id])?.remove(0))
}

/// [`playlist_tracks`] of several: a song that is in more than one is read once.
fn tracks_of_playlists(
    c: &Core,
    s: &Session,
    lists: &[Id],
) -> Result<Vec<Vec<(Id, SongFacts)>>, EngineError> {
    let pairs: Vec<Vec<(Id, Id)>> = (lists.iter())
        .map(|id| c.playlist_item_ids_unchecked(s, *id))
        .collect::<Result<_, _>>()?;
    let mut ids: Vec<Id> = pairs.iter().flatten().map(|p| p.1).collect();
    ids.sort_unstable();
    ids.dedup();
    let found = c.song_lengths(s, &ids)?;
    let seen = |pairs: Vec<(Id, Id)>| {
        (pairs.into_iter())
            .filter_map(|(entry, item)| found.get(&item).map(|v| (entry, *v)))
            .collect()
    };
    Ok(pairs.into_iter().map(seen).collect())
}

/// Playlists and their entries as cards: the covers of all in one read.
fn cards_of(
    c: &Core,
    s: &Session,
    lists: &[(&Playlist, &[(Id, SongFacts)])],
) -> Result<Vec<PlaylistCard>, EngineError> {
    let firsts: Vec<Id> = (lists.iter())
        .filter_map(|(_, tracks)| Some(tracks.first()?.1.id))
        .collect();
    let covers = tracks_by_id(c, s, &firsts, false)?;
    Ok(lists
        .iter()
        .map(|(pl, tracks)| PlaylistCard {
            id: pl.id,
            name: pl.name.clone(),
            track_count: u32::try_from(tracks.len()).unwrap_or(u32::MAX),
            duration_ms: tracks.iter().filter_map(|(_, v)| v.runtime_ms).sum(),
            cover: (tracks.first())
                .and_then(|(_, v)| covers.get(&v.id))
                .and_then(|v| track_row(v).cover),
            updated_at: pl.updated_at,
        })
        .collect())
}

fn playlist_cards(
    c: &Core,
    s: &Session,
    lists: &[&Playlist],
) -> Result<Vec<PlaylistCard>, EngineError> {
    let tracks = tracks_of_playlists(c, s, &lists.iter().map(|pl| pl.id).collect::<Vec<_>>())?;
    let both: Vec<(&Playlist, &[(Id, SongFacts)])> = (lists.iter().copied())
        .zip(tracks.iter().map(Vec::as_slice))
        .collect();
    cards_of(c, s, &both)
}

fn all_playlist_cards(c: &Core, s: &Session) -> Result<Vec<PlaylistCard>, EngineError> {
    playlist_cards(c, s, &audio_playlists(c, s)?.iter().collect::<Vec<_>>())
}

/// `GET /music/playlists`: the person's audio playlists as cards.
async fn playlists(State(st): State<V1State>, a: Authed) -> Result<Json<PlaylistList>, ApiError> {
    let s = a.session;
    Ok(Json(PlaylistList {
        playlists: blocking(&st.core, move |c| all_playlist_cards(c, &s)).await?,
    }))
}

#[derive(Deserialize)]
struct PlaylistParams {
    limit: Option<usize>,
    /// Only what stands behind this entry.
    after: Option<Id>,
}

/// `GET /music/playlists/{id}?limit=&after=`: the tracks as `TrackRow`s with the entry id of each place (what
/// the playlist edit routes take). All of them without `limit`; with it `nextAfter` names the entry the
/// next page goes on behind. A stranger's or a video playlist answers `404`, and so does an `after`
/// that is no longer in the list.
async fn playlist(
    State(st): State<V1State>,
    a: Authed,
    imports: crate::playlist_import::Svc,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<PlaylistParams>,
) -> Result<Json<PlaylistDetail>, ApiError> {
    let s = a.session;
    if p.limit == Some(0) {
        return Err(invalid("limit must be at least 1"));
    }
    Ok(Json(
        blocking(&st.core, move |c| {
            let pl = c.playlist(&s, id)?;
            if pl.media != PlaylistMedia::Audio {
                return Err(EngineError::NotFound);
            }
            let all = playlist_tracks(c, &s, id)?;
            let from = match p.after {
                None => 0,
                Some(e) => {
                    let at = all.iter().position(|(entry, _)| *entry == e);
                    at.ok_or(EngineError::NotFound)? + 1
                }
            };
            let to = p
                .limit
                .map_or(all.len(), |n| all.len().min(from.saturating_add(n)));
            let part = &all[from..to];
            let ids: Vec<Id> = part.iter().map(|(_, v)| v.id).collect();
            let rows = tracks_by_id(c, &s, &ids, true)?;
            // Gone between the two reads: it counts as never read.
            let there = part
                .iter()
                .filter_map(|(e, v)| Some((*e, rows.get(&v.id)?)));
            let (entry_ids, tracks) = there.map(|(e, v)| (e, track_row(v))).unzip();
            Ok(PlaylistDetail {
                playlist: cards_of(c, &s, &[(&pl, &all)])?.remove(0),
                entry_ids,
                tracks,
                next_after: (to < all.len()).then(|| part.last().map(|l| l.0)).flatten(),
                imported: match &imports {
                    Some(i) => i.imported(s.user.id, id)?,
                    None => false,
                },
            })
        })
        .await?,
    ))
}

// ---- the home bundle ----

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct HomeParams {
    /// Rows of `recentlyHeard` and `recentlyPlayed` (default 12, 1 to 50).
    played: Option<u32>,
    /// Rows of `added` (default 20, 1 to 50).
    added: Option<u32>,
    /// Rows of `frequent` (default 12, 1 to 50).
    frequent: Option<u32>,
    /// Rows of `random` (default 12, 1 to 50).
    random: Option<u32>,
    /// Rows of `favourites.tracks` (default 200, 1 to 500).
    favourites: Option<u32>,
    library_id: Option<Id>,
    /// Any text: the same seed picks the same `random` rail (then the answer keeps its `ETag`).
    /// Without it every request picks anew.
    seed: Option<String>,
}

/// Up to `n` albums of the library at random; the same pick for the same `seed`, so a bundle
/// asked with a `seed` that nothing changed in answers the same bytes (and `304`).
fn random_albums(
    c: &Core,
    s: &Session,
    lib: Option<Id>,
    n: usize,
    seed: u64,
) -> Result<Vec<ItemView>, EngineError> {
    let q = ItemQuery {
        library: lib,
        kinds: vec![ItemKind::Album],
        recursive: true,
        sort: vec![(SortField::SortName, SortOrder::Ascending)],
        ..ItemQuery::default()
    };
    let all = c.list_ids(s, q, SORT_CAP)?;
    let total = all.len();
    if total <= n {
        return albums_by_id(c, s, &all);
    }
    let mut rng = <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(seed);
    let mut picks = rand::seq::index::sample(&mut rng, total, n).into_vec();
    picks.sort_unstable();
    let ids: Vec<Id> = picks.into_iter().map(|at| all[at]).collect();
    albums_by_id(c, s, &ids)
}

/// `GET /music/home`: every rail of the Music start page in one answer. The same rows the app
/// builds from its separate calls: `recentlyHeard` is `/music/albums?sort=recent`, `added` is
/// `?sort=newest`, `favourites` is `/music/tracks?favorite=true&sort=newest`, `genres` and `mixes`
/// are `/music/genres` and `/music/mixes`. Every key is always present; a person without music
/// gets `summary.available: false` and empty lists. `random` is fresh on every request (as the app
/// showed it before this route existed); with `seed=<text>` the pick is fixed, so the answer (and
/// its `ETag`) stays the same while nothing else changes. (The
/// random row is meant to be new on every open; the seed keeps 304 possible.)
async fn home(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<HomeParams>,
) -> Result<Json<MusicHome>, ApiError> {
    let list = |n: Option<u32>, default: u32| n.unwrap_or(default).clamp(1, 50) as usize;
    let (played_n, added_n, frequent_n, random_n) = (
        list(p.played, 12),
        list(p.added, 20),
        list(p.frequent, 12),
        list(p.random, 12),
    );
    let favourites_n = p.favourites.unwrap_or(200).clamp(1, 500);
    let lib = p.library_id;
    let seed_text = p.seed.filter(|t| !t.is_empty());
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            let summary = summary_of(c, &s)?;
            if !summary.available {
                return Ok(MusicHome {
                    summary,
                    recently_heard: Vec::new(),
                    recently_played: Vec::new(),
                    added: Vec::new(),
                    frequent: Vec::new(),
                    random: Vec::new(),
                    playlists: Vec::new(),
                    favourites: FavouriteTracks::default(),
                    genres: Vec::new(),
                    mixes: Vec::new(),
                });
            }
            let played = played_albums(c, &s, lib)?;
            let cards = |ids: &[Id]| -> Result<Vec<AlbumCard>, EngineError> {
                Ok(albums_by_id(c, &s, ids)?.iter().map(album_card).collect())
            };
            let recently_heard = cards(&played.albums[..played.albums.len().min(played_n)])?;
            let sizes = c.album_sizes(&played.albums)?;
            // Played at least by half.
            let half = |id: &&Id| {
                let all = sizes.get(*id).copied().unwrap_or(0);
                all > 0 && played.tracks_played.get(*id).copied().unwrap_or(0) * 2 >= all
            };
            let half: Vec<Id> =
                (played.albums.iter().filter(half).take(played_n).copied()).collect();
            let recently_played = cards(&half)?;
            let mut by_plays = played.albums.clone();
            // Most played first; albums with the same count stay in the order they were heard.
            by_plays
                .sort_by_key(|id| std::cmp::Reverse(played.plays.get(id).copied().unwrap_or(0)));
            by_plays.truncate(frequent_n);
            let frequent = cards(&by_plays)?;
            let added = c
                .items_ex(
                    &s,
                    ItemQuery {
                        library: lib,
                        kinds: vec![ItemKind::Album],
                        recursive: true,
                        sort: vec![(SortField::DateCreated, SortOrder::Descending)],
                        limit: u32::try_from(added_n).unwrap_or(20),
                        ..ItemQuery::default()
                    },
                    false,
                )?
                .items
                .iter()
                .map(album_card)
                .collect();
            let seed = match &seed_text {
                Some(t) => seed_of(&s, t),
                None => rand::random::<u64>(),
            };
            let random = random_albums(c, &s, lib, random_n, seed)?
                .iter()
                .map(album_card)
                .collect();
            let fav = c.items_ex(
                &s,
                ItemQuery {
                    library: lib,
                    kinds: vec![ItemKind::Track],
                    recursive: true,
                    is_favorite: Some(true),
                    sort: vec![(SortField::DateCreated, SortOrder::Descending)],
                    limit: favourites_n,
                    ..ItemQuery::default()
                },
                true,
            )?;
            let genres = c
                .genres(
                    &s,
                    ItemQuery {
                        library: lib,
                        kinds: vec![ItemKind::Track],
                        limit: ItemQuery::MAX_LIMIT,
                        ..ItemQuery::default()
                    },
                )?
                .items;
            // Mixes are a bonus: a night job that is not ready never fails the start page.
            let mixes = mix_cards(c, &s).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "music home: the mixes could not be read");
                Vec::new()
            });
            Ok(MusicHome {
                summary,
                recently_heard,
                recently_played,
                added,
                frequent,
                random,
                playlists: all_playlist_cards(c, &s)?,
                favourites: FavouriteTracks {
                    total: fav.total.unwrap_or(0),
                    tracks: fav.items.iter().map(track_row).collect(),
                },
                genres,
                mixes,
            })
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(containers: &[&str], codecs: &[&str]) -> p::Capabilities {
        p::Capabilities {
            containers: containers.iter().map(|s| (*s).to_owned()).collect(),
            audio_codecs: codecs.iter().map(|s| (*s).to_owned()).collect(),
            ..p::Capabilities::default()
        }
    }

    #[test]
    fn dates_come_out_right() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(951_782_400_000), "2000-02-29");
        assert_eq!(ymd(1_700_000_000_000), "2023-11-14");
        assert_eq!(ymd(-86_400_000), "1969-12-31");
    }

    #[test]
    fn a_browser_plays_what_its_lists_name() {
        let chrome = common_browser();
        let v = decide_audio("mp3", "mp3", Some("mp3"), Some(320_000), &chrome, true);
        assert!(v.playable && v.reasons.is_empty());
        // m4a files come as `mov,mp4,m4a,3gp,3g2,mj2`.
        let v = decide_audio(
            "mov,mp4,m4a,3gp,3g2,mj2",
            "m4a",
            Some("aac"),
            None,
            &chrome,
            true,
        );
        assert!(v.playable, "{:?}", v.reasons);
        let v = decide_audio("flac", "flac", Some("flac"), None, &chrome, true);
        assert!(v.playable);
        // ALAC in an m4a: the container is fine, the codec is not (Chrome, Firefox).
        let v = decide_audio(
            "mov,mp4,m4a,3gp,3g2,mj2",
            "m4a",
            Some("alac"),
            None,
            &chrome,
            true,
        );
        assert!(!v.playable);
        assert!(v.reasons.contains(&p::Reason::AudioCodecUnsupported));
        assert!(v.reasons.contains(&p::Reason::NoTranscoder));
        // A Safari that lists ALAC plays it.
        let safari = caps(&["mp4", "m4a"], &["alac", "aac"]);
        assert!(
            decide_audio(
                "mov,mp4,m4a,3gp,3g2,mj2",
                "m4a",
                Some("alac"),
                None,
                &safari,
                true
            )
            .playable
        );
        // WMA and APE play nowhere.
        let v = decide_audio("asf", "wma", Some("wmav2"), None, &chrome, true);
        assert!(!v.playable);
        assert!(v.reasons.contains(&p::Reason::ContainerUnsupported));
        let v = decide_audio("ape", "ape", Some("ape"), None, &chrome, true);
        assert!(!v.playable);
    }

    #[test]
    fn a_bitrate_over_the_cap_is_named_but_does_not_stop_a_playable_file() {
        let mut c = common_browser();
        c.max_bitrate = Some(128_000);
        let v = decide_audio("flac", "flac", Some("flac"), Some(900_000), &c, true);
        assert!(v.playable);
        assert_eq!(v.reasons, [p::Reason::BitrateTooHigh]);
    }

    #[test]
    fn wav_is_pcm() {
        let c = common_browser();
        assert!(decide_audio("wav", "wav", Some("pcm_s16le"), None, &c, true).playable);
        assert_eq!(browser_support("pcm_s16le"), BrowserSupport::All);
        assert_eq!(browser_support("alac"), BrowserSupport::Limited);
        assert_eq!(browser_support("wmav2"), BrowserSupport::None);
        assert!(is_lossless("pcm_s24le") && is_lossless("FLAC") && !is_lossless("mp3"));
    }

    #[test]
    fn an_unprobed_file_is_judged_by_its_extension() {
        let c = common_browser();
        let v = decide_audio("", "mp3", None, None, &c, false);
        assert!(v.playable);
        assert!(v.reasons.contains(&p::Reason::NotProbed));
        assert!(!decide_audio("", "wma", None, None, &c, false).playable);
    }

    #[test]
    fn mime_types_match_the_codec() {
        assert_eq!(mime_of("mp3", "mp3", Some("mp3")), "audio/mpeg");
        assert_eq!(mime_of("flac", "flac", Some("flac")), "audio/flac");
        assert_eq!(mime_of("mov,mp4,m4a", "m4a", Some("aac")), "audio/mp4");
        assert_eq!(
            mime_of("ogg", "ogg", Some("vorbis")),
            "audio/ogg; codecs=vorbis"
        );
        assert_eq!(mime_of("wav", "wav", Some("pcm_s16le")), "audio/wav");
    }
}

// ---- radio and daily mixes ----

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RadioParams {
    /// A track, album or artist.
    seed: Option<Id>,
    /// A genre name: a radio of that genre (then `seed` is not needed).
    genre: Option<String>,
    /// Comma separated track ids that played lately (at most 1000 are read).
    exclude: Option<String>,
    limit: Option<u32>,
    /// Tracks the autoplay already took from this seed (the same-artist lift fades with it).
    offset: Option<u32>,
}

/// `GET /music/radio?seed=&genre=&exclude=&limit=&offset=`: an endless mix from the person's own library. Ask
/// again with the queue's tail as `exclude` when the queue runs low. `404` for a seed they
/// cannot see.
async fn radio(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<RadioParams>,
) -> Result<Json<Radio>, ApiError> {
    let genre = p.genre.filter(|g| !g.trim().is_empty());
    if p.seed.is_none() && genre.is_none() {
        return Err(invalid("a track, album or artist id or a genre is needed"));
    }
    let seed = p.seed;
    let mut exclude = Vec::new();
    for part in p.exclude.as_deref().unwrap_or("").split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        exclude.push(Id::from_hex(part).map_err(|_| invalid("not a list of ids"))?);
        if exclude.len() >= engine_core::music_mix::EXCLUDE_MAX {
            break;
        }
    }
    let limit = p.limit.unwrap_or(40).clamp(1, 100) as usize;
    let offset = p.offset.unwrap_or(0) as usize;
    let s = a.session;
    Ok(Json(Radio {
        tracks: blocking(&st.core, move |c| {
            let ids = c.music_radio(&s, seed, genre.as_deref(), &exclude, limit, offset)?;
            rows_of(c, &s, &ids)
        })
        .await?,
    }))
}

/// `GET /music/mixes`: up to six mixes made for this person today ("Für dich") plus, with enough fitting
/// tracks, the weekly picks (`weekly`, last). The night job has them ready; empty when there
/// is nothing to mix (the web hides the row).
async fn mixes(State(st): State<V1State>, a: Authed) -> Result<Json<Mixes>, ApiError> {
    let s = a.session;
    Ok(Json(Mixes {
        mixes: blocking(&st.core, move |c| mix_cards(c, &s)).await?,
    }))
}

/// Today's mixes as cards (`GET /music/mixes` and the `mixes` of the home bundle).
fn mix_cards(c: &Core, s: &Session) -> Result<Vec<MixCard>, EngineError> {
    let mut out = Vec::new();
    for m in c.music_mixes(s)? {
        let first = rows_of(c, s, &m.track_ids[..m.track_ids.len().min(4)])?;
        out.push(MixCard {
            cover: first.iter().find_map(|t| t.cover.clone()),
            id: m.id,
            kind: match m.kind {
                MixKind::Favourites => WireMixKind::Favourites,
                MixKind::Rediscover => WireMixKind::Rediscover,
                MixKind::New => WireMixKind::New,
                MixKind::Genre => WireMixKind::Genre,
                MixKind::Artist => WireMixKind::Artist,
                MixKind::Decade => WireMixKind::Decade,
                MixKind::Weekly => WireMixKind::Weekly,
            },
            genre: m.genre,
            artist: m.artist,
            decade: m.decade,
            track_count: m.track_ids.len(),
        });
    }
    Ok(out)
}

/// The name of one of today's mixes (`favourites`, `genre-rock`): only compared with the person's own mixes, never a file name.
#[derive(Deserialize)]
struct MixId(String);

/// `GET /music/mixes/{id}`: the tracks of one of today's mixes, in play order.
async fn mix_tracks(
    State(st): State<V1State>,
    a: Authed,
    V1Path(MixId(id)): V1Path<MixId>,
) -> Result<Json<Radio>, ApiError> {
    let s = a.session;
    Ok(Json(Radio {
        tracks: blocking(&st.core, move |c| {
            let m = c
                .music_mixes(&s)?
                .into_iter()
                .find(|m| m.id == id)
                .ok_or(EngineError::NotFound)?;
            rows_of(c, &s, &m.track_ids)
        })
        .await?,
    }))
}
