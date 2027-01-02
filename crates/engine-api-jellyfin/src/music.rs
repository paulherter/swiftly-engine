//! Music over the Jellyfin routes (Finamp, Symfonium): artists, music genres, instant mixes,
//! lyrics and `Audio/{id}/universal` (direct play or an ffmpeg transcode to mp3, aac or opus).
//! The audio bytes come from the file row. A transcode from the start is an offline copy (MU-7):
//! written once into the cache with tags and cover (`engine_core::audio_copy`) and served like a
//! file (Range, `Content-Length`, `ETag`); a seek (`StartTimeTicks`) is a live pipe as before.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use engine_core::audio_copy::{AudioCopy, Build, CopyClient, CopyPlan, send_growing};
use engine_core::sound::SoundSlot;
use engine_core::{ArtistSlot, Core};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, StreamKind, StreamRow};
use engine_ffmpeg::audio::{CopyTarget, Quality};
use serde_json::{Value, json};
use swiftly_proto::item::{BaseItemDto, QueryResult};
use tokio_util::io::ReaderStream;

use crate::ci::{PId, PName};
use crate::dto::{self, Fields};
use crate::error::ApiError;
use crate::stream::while_allowed;

type ApiResult<T> = Result<T, ApiError>;
use crate::extract::Authed;
use crate::{AppState, blocking, handlers};

/// `GET /Artists/AlbumArtists`: the album artists of the user's music libraries.
pub async fn album_artists(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    handlers::items_inner_with(st, a, |q| {
        q.kinds = vec![ItemKind::Artist];
        q.recursive = true;
    })
    .await
}

/// `GET /Artists`: the album artists plus the performing artists (people named on tracks who
/// are no album artist), as Jellyfin lists every artist of the library. Without such people, or
/// for a list narrowed by ids or favourites, it is the album-artist list.
pub async fn artists(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let mut query = handlers::build_query(&a.query)?;
    if !query.ids.is_empty() || query.is_favorite == Some(true) || !query.genres.is_empty() {
        return album_artists(State(st), a).await;
    }
    if a.query.u32("limit")?.is_none() {
        query.limit = u32::MAX;
    }
    let term = query.search.take();
    let sorted = !query.sort.is_empty();
    let start = query.start as usize;
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let fields = Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    );
    let s = a.session.clone();
    let t = term.clone();
    let (slots, total, has_guests) = blocking(&st.core, move |c| {
        c.artists_page(&s, query, t.as_deref(), sorted, desc)
    })
    .await?;
    if !has_guests {
        return album_artists(State(st), a).await;
    }
    let server = st.core.server_id();
    let items = slots
        .iter()
        .filter_map(|slot| match slot {
            ArtistSlot::Real(v) => handlers::list_dto(&st, v, &fields),
            ArtistSlot::Guest(g) => dto::performing_artist_dto(server, g),
        })
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: i64::try_from(total).unwrap_or(i64::MAX),
        start_index: Some(start as i64),
    }))
}

/// `GET /Artists/{name}` (a hex id works too).
pub async fn artist(
    State(st): State<AppState>,
    Path(PName(name)): Path<PName>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    let policy = a.session.user.policy.clone();
    let admin = a.session.is_admin();
    let s = a.session;
    let want = name.to_lowercase();
    let view = blocking(&st.core, move |c| {
        if let Ok(id) = Id::from_hex(&want)
            && let Ok(v) = c.item(&s, id)
            && v.row.kind == ItemKind::Artist
        {
            return Ok(Ok(v));
        }
        let page = c.items_ex(
            &s,
            ItemQuery {
                kinds: vec![ItemKind::Artist],
                recursive: true,
                search: Some(want.chars().take(200).collect()),
                limit: 100,
                ..ItemQuery::default()
            },
            false,
        )?;
        let key = engine_core::artist_key(&want);
        if let Some(v) = engine_core::one_artist_named(page.items, &name) {
            return Ok(Ok(v));
        }
        // No album artist of that name or id: a person named on tracks. One who is also an album
        // artist is that album artist (one page, not two).
        let guest = c
            .track_artist_spellings(&s, performing_query())?
            .into_iter()
            .find(|g| {
                engine_core::artist_key(g) == key
                    || Id::from_hex(&want).is_ok_and(|i| i == dto::performing_artist_id(g))
            })
            .ok_or(EngineError::NotFound)?;
        // By the name that was asked for: it may tell two apart that differ in case only.
        let asked = if engine_core::artist_key(&guest) == key {
            &name
        } else {
            &guest
        };
        Ok(match c.real_artist_named(&s, asked)? {
            Some(v) => Ok(v),
            None => Err(guest),
        })
    })
    .await?;
    let view = match view {
        Ok(v) => v,
        Err(name) => {
            return dto::performing_artist_dto(st.core.server_id(), &name)
                .map(Json)
                .ok_or(ApiError(EngineError::NotFound));
        }
    };
    let d = dto::item_dto(
        st.core.server_id(),
        &view,
        &Fields::detail(&policy, admin),
        true,
    )
    .ok_or(ApiError(EngineError::NotFound))?;
    Ok(Json(d))
}

fn performing_query() -> ItemQuery {
    ItemQuery {
        kinds: vec![ItemKind::Track],
        recursive: true,
        ..ItemQuery::default()
    }
}

/// The name behind a performing artist id ([`dto::performing_artist_id`]) among the tracks the
/// person sees; `NotFound` when none names that person.
pub fn performing_name(
    c: &Core,
    s: &engine_core::Session,
    id: Id,
) -> engine_domain::Result<String> {
    c.track_artist_spellings(s, performing_query())?
        .into_iter()
        .find(|g| dto::performing_artist_id(g) == id)
        .ok_or(EngineError::NotFound)
}

/// The tracks of a performing artist id (the hash of a name from the artist tags): the tracks of
/// the album artist of that name when there is one, plus every track naming them. `NotFound`
/// when no track names that person.
pub fn performing_tracks(
    c: &Core,
    s: &engine_core::Session,
    seed: Id,
) -> engine_domain::Result<Vec<engine_core::ItemView>> {
    let name = performing_name(c, s, seed)?;
    let key = engine_core::artist_key(&name);
    let mut have: std::collections::HashSet<Id> = std::collections::HashSet::new();
    let mut out: Vec<engine_core::ItemView> = Vec::new();
    if let Some(real) = c.real_artist_named(s, &name)? {
        let q = ItemQuery {
            parent: Some(real.row.id),
            ..performing_query()
        };
        for v in c.items_unpaged(s, q, false)?.items {
            if have.insert(v.row.id) {
                out.push(v);
            }
        }
    }
    let had = out.len();
    // The search index holds these tags. A name it cannot find as written (a tag with odd spaces)
    // is looked for in every track.
    let indexed = name.chars().count() >= 3;
    let mut scan = ItemQuery {
        limit: ItemQuery::MAX_LIMIT,
        search: indexed.then(|| name.clone()),
        ..performing_query()
    };
    loop {
        let page = c.items_ex(s, scan.clone(), false)?.items;
        let n = page.len();
        for v in page {
            let named = v
                .music
                .as_ref()
                .and_then(|m| m.track_artist.as_deref())
                .is_some_and(|t| {
                    engine_core::split_artist_names(t)
                        .iter()
                        .any(|n| engine_core::artist_key(n) == key)
                });
            if named && have.insert(v.row.id) {
                out.push(v);
            }
        }
        if n >= ItemQuery::MAX_LIMIT as usize {
            scan.start += ItemQuery::MAX_LIMIT;
        } else if scan.search.is_some() && out.len() == had {
            scan.search = None;
            scan.start = 0;
        } else {
            break;
        }
    }
    Ok(out)
}

fn genre_names(
    c: &Core,
    s: &engine_core::Session,
    mut q: ItemQuery,
) -> engine_domain::Result<Vec<String>> {
    q.kinds = vec![ItemKind::Track];
    q.start = 0;
    q.limit = ItemQuery::MAX_LIMIT;
    Ok(c.genres(s, q)?.items)
}

/// The names behind `GenreIds` (ids made by [`dto::genre_id`]), of films, series and music.
pub(crate) fn genres_of(
    c: &Core,
    s: &engine_core::Session,
    ids: &[Id],
) -> engine_domain::Result<Vec<String>> {
    let all = ItemQuery {
        limit: u32::MAX,
        ..ItemQuery::default()
    };
    let mut names = c.genres(s, all.clone())?.items;
    names.extend(genre_names(c, s, all)?);
    names.retain(|n| ids.contains(&dto::genre_id(n)));
    names.dedup();
    Ok(names)
}

/// `GET /MusicGenres` (`ParentId`, `SearchTerm`, `SortOrder`, `StartIndex`, `Limit`); with
/// `Fields=ItemCounts` each genre says how many albums and songs it has.
pub async fn music_genres(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<Value>>> {
    a.check_user(a.query.id("userid")?).await?;
    let term = a
        .query
        .get("searchterm")
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase);
    let fields = a.query.list("fields");
    let counted = fields.iter().any(|f| f.eq_ignore_ascii_case("itemcounts"));
    let of = ItemQuery {
        parent: a.query.id("parentid")?.filter(|p| *p != dto::root_id()),
        kinds: vec![ItemKind::Track],
        ..ItemQuery::default()
    };
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let start = a.query.u32("startindex")?.unwrap_or(0) as usize;
    let limit = a.query.u32("limit")?.map_or(usize::MAX, |l| l as usize);
    let s = a.session;
    let mut names: Vec<(String, Option<(u64, u64)>)> = blocking(&st.core, move |c| {
        if let Some(all) = c.music_genre_counts(&s, of.clone())? {
            let all = all.into_iter();
            return Ok(all
                .map(|(n, songs, albums)| (n, Some((songs, albums))))
                .collect());
        }
        let names = genre_names(c, &s, of)?.into_iter();
        Ok(names.map(|n| (n, None)).collect())
    })
    .await?;
    names.retain(|(n, _)| term.as_ref().is_none_or(|t| n.to_lowercase().contains(t)));
    if desc {
        names.reverse();
    }
    let total = names.len() as i64;
    let server = st.core.server_id();
    let items = names
        .iter()
        .skip(start)
        .take(limit)
        .filter_map(|(n, counts)| {
            let mut d = serde_json::to_value(dto::music_genre_dto(server, n)?).ok()?;
            if let Some((songs, albums)) = counts.filter(|_| counted) {
                d["SongCount"] = songs.into();
                d["AlbumCount"] = albums.into();
            }
            Some(d)
        })
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: Some(start as i64),
    }))
}

/// `GET /MusicGenres/{name}`.
pub async fn music_genre(
    State(st): State<AppState>,
    Path(PName(name)): Path<PName>,
    a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    let s = a.session;
    let want = name.to_lowercase();
    let names = blocking(&st.core, move |c| genre_names(c, &s, ItemQuery::default())).await?;
    let found = names.iter().find(|n| n.to_lowercase() == want);
    found
        .and_then(|n| dto::music_genre_dto(st.core.server_id(), n))
        .map(Json)
        .ok_or(ApiError(EngineError::NotFound))
}

/// `GET /Items/{id}/InstantMix` (and the Albums, Artists, Songs, MusicGenres, Playlists twins):
/// tracks that fit the seed, ranked by the same core as `/music/radio` (artist, genre, era, taste).
/// Extension keys: `ExcludeItemIds` (what played lately) and `Offset` (tracks taken so far).
pub async fn instant_mix(
    State(st): State<AppState>,
    Path(PId(seed)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    mix_for(st, a, seed).await
}

/// `GET /Artists/InstantMix?id=`.
pub async fn instant_mix_query(
    State(st): State<AppState>,
    a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let id = a
        .query
        .id("id")?
        .ok_or_else(|| crate::error::bad_request("id is required"))?;
    mix_for(st, a, id).await
}

async fn mix_for(
    st: AppState,
    mut a: Authed,
    seed: Id,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let limit = a.query.u32("limit")?.unwrap_or(100).clamp(1, 500) as usize;
    let offset = a.query.u32("offset")?.unwrap_or(0) as usize;
    let mut exclude = a.query.ids("excludeitemids")?;
    exclude.truncate(engine_core::music_mix::EXCLUDE_MAX);
    let fields = crate::handlers::list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let items = blocking(&st.core, move |c| {
        let ids = match c.item(&s, seed) {
            Ok(v) => match v.row.kind {
                ItemKind::Track | ItemKind::Album | ItemKind::Artist => {
                    c.music_radio(&s, Some(seed), None, &exclude, limit, offset)?
                }
                // Jellyfin's `GetInstantMixFromItem`: a film or series has no mix, and says so
                // with an empty list.
                _ => Vec::new(),
            },
            Err(_) => {
                if let Ok(entries) = c.playlist_item_ids(&s, seed) {
                    let tracks: Vec<Id> = entries.into_iter().map(|(_, i)| i).collect();
                    c.music_radio_tracks(&s, &tracks, &exclude, limit, offset)?
                } else if let Some(name) = genre_names(c, &s, ItemQuery::default())?
                    .into_iter()
                    .find(|n| dto::genre_id(n) == seed)
                {
                    // A music genre id (the hash of its name).
                    c.music_radio(&s, None, Some(&name), &exclude, limit, offset)?
                } else {
                    let tracks: Vec<Id> = performing_tracks(c, &s, seed)?
                        .iter()
                        .map(|v| v.row.id)
                        .collect();
                    c.music_radio_tracks(&s, &tracks, &exclude, limit, offset)?
                }
            }
        };
        let mut found = std::collections::HashMap::new();
        for chunk in ids.chunks(200) {
            let page = c.items_ex(
                &s,
                ItemQuery {
                    ids: chunk.to_vec(),
                    kinds: vec![ItemKind::Track],
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                },
                false,
            )?;
            found.extend(page.items.into_iter().map(|v| (v.row.id, v)));
        }
        Ok(ids
            .iter()
            .filter_map(|i| found.remove(i))
            .collect::<Vec<_>>())
    })
    .await?;
    let items = crate::handlers::with_path_sources(&st, &who, &fields, items).await?;
    let server = st.core.server_id();
    let items: Vec<BaseItemDto> = items
        .iter()
        .filter_map(|v| dto::item_dto(server, v, &fields, false))
        .collect();
    Ok(Json(QueryResult {
        total_record_count: items.len() as i64,
        start_index: Some(0),
        items,
    }))
}

/// `GET /Audio/{id}/Lyrics`: from a sidecar (`.lrc`, `.elrc`, `.txt`) or the tags of the track;
/// 404 without, as Jellyfin 10.10 answers. One line is `{Text, Start?}` with `Start` in ticks
/// (absent for plain text); `Metadata` is `{}` because Jellyfin's `LyricMetadata` is an empty
/// object with every field null (left out by its serializer) for lyrics read from files.
pub async fn lyrics(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    let lyrics = blocking(&st.core, move |c| c.lyrics(&s, id)).await?;
    let lyrics = lyrics.ok_or(ApiError(EngineError::NotFound))?;
    let lines: Vec<Value> = lyrics
        .lines
        .iter()
        .map(|l| match l.start_ms {
            Some(ms) => json!({"Text": l.text, "Start": ms * 10_000}),
            None => json!({"Text": l.text}),
        })
        .collect();
    Ok(Json(json!({"Metadata": {}, "Lyrics": lines})))
}

struct Target {
    codec: &'static str,
    format: &'static str,
    mime: &'static str,
    lib: &'static str,
}

const TARGETS: [Target; 4] = [
    Target {
        codec: "mp3",
        format: "mp3",
        mime: "audio/mpeg",
        lib: "libmp3lame",
    },
    Target {
        codec: "aac",
        format: "adts",
        mime: "audio/aac",
        lib: "aac",
    },
    Target {
        codec: "opus",
        format: "ogg",
        mime: "audio/ogg",
        lib: "libopus",
    },
    Target {
        codec: "flac",
        format: "flac",
        mime: "audio/flac",
        lib: "flac",
    },
];

/// What a client asks for, from the `universal` / `stream` query.
struct Want {
    /// What the client plays: containers, each with the codecs it takes in there (none: any).
    plays: Vec<(String, Vec<String>)>,
    /// What it wants when it does not play the file, best first.
    codecs: Vec<String>,
    transcoding_container: Option<String>,
    /// The most the original may weigh (`MaxStreamingBitrate`), in bit/s.
    max_bitrate: Option<i64>,
    /// What a conversion should weigh (`AudioBitRate`), in bit/s.
    bitrate: Option<i64>,
    max_channels: Option<i64>,
    /// The most channels of a conversion.
    out_channels: Option<i64>,
    max_sample_rate: Option<i64>,
    /// The highest sample rate of a conversion.
    out_sample_rate: Option<i64>,
    /// `PlaybackInfo` decided already that the file has to be converted.
    decided: bool,
    start_ticks: i64,
    force_direct: bool,
}

/// Extensions of `stream.{ext}` that name a format the engine makes.
const MADE: [&str; 8] = ["mp3", "aac", "m4a", "mp4", "opus", "ogg", "oga", "flac"];

fn wanted(a: &Authed, ext: Option<&str>) -> Want {
    let low = |k: &str| -> Vec<String> {
        a.query
            .list(k)
            .iter()
            .flat_map(|v| v.split(','))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let number = |k: &str| {
        let n = a.query.get(k).and_then(|v| v.parse::<i64>().ok());
        n.filter(|n| *n > 0)
    };
    // `webm|opus`: this codec in that container.
    let mut plays: Vec<(String, Vec<String>)> = low("container")
        .iter()
        .filter_map(|c| {
            let mut parts = c.split('|').map(str::to_owned);
            Some((parts.next().filter(|c| c.len() <= 16)?, parts.collect()))
        })
        .collect();
    let ext = ext.map(str::to_ascii_lowercase);
    let ext = ext.filter(|e| MADE.contains(&e.as_str()));
    if plays.is_empty() {
        plays.extend(ext.clone().map(|e| (e, vec![])));
    }
    let mut codecs = low("audiocodec");
    if codecs.is_empty() {
        // `stream.mp3`-style clients put the codec in the container.
        codecs = plays.iter().map(|(c, _)| c.clone()).collect();
    }
    let max_channels = number("maxaudiochannels");
    let max_sample_rate = number("maxaudiosamplerate");
    Want {
        plays,
        codecs,
        transcoding_container: low("transcodingcontainer").into_iter().next().or(ext),
        max_bitrate: number("maxstreamingbitrate"),
        bitrate: number("audiobitrate"),
        max_channels,
        out_channels: engine_core::audio_out::tightest([
            max_channels,
            number("transcodingaudiochannels"),
            number("transcodingmaxaudiochannels"),
        ]),
        max_sample_rate,
        out_sample_rate: engine_core::audio_out::tightest([
            max_sample_rate,
            number("audiosamplerate"),
        ]),
        decided: a.query.get("transcodereasons").is_some(),
        start_ticks: a
            .query
            .get("starttimeticks")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
            .max(0),
        force_direct: a.query.bool("static").unwrap_or(false),
    }
}

impl Want {
    /// What a conversion weighs, in kbit/s.
    fn kbps(&self, codec: &str) -> u32 {
        let most = if codec == "opus" { 256 } else { 320 };
        let asked = match (self.bitrate, self.max_bitrate) {
            (Some(b), Some(most)) => Some(b.min(most)),
            (b, most) => b.or(most),
        };
        u32::try_from(asked.map_or(192, |b| (b / 1000).clamp(32, most))).unwrap_or(192)
    }
}

/// One name for containers that are the same thing under several extensions.
fn same(container: &str) -> &str {
    match container {
        "oga" => "ogg",
        "m4b" | "mp4" => "m4a",
        c => c,
    }
}

/// Direct play when the file already is something the client listed (and fits its limits). As in
/// Jellyfin `Container` says what the client plays; `AudioCodec` is only the target of a conversion.
fn direct_ok(
    w: &Want,
    container: &str,
    name: &str,
    audio: Option<&StreamRow>,
    bitrate: Option<i64>,
) -> bool {
    if w.force_direct {
        return true;
    }
    let over = |most: Option<i64>, have: Option<i64>| most.zip(have).is_some_and(|(m, h)| h > m);
    if w.decided
        || over(w.max_bitrate, bitrate)
        || over(
            w.max_channels,
            audio.and_then(|a| a.channels).map(i64::from),
        )
        || over(
            w.max_sample_rate,
            audio.and_then(|a| a.sample_rate).map(i64::from),
        )
    {
        return false;
    }
    let ext = name
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    let codec = audio.and_then(|a| a.codec.as_deref()).unwrap_or("");
    let named = |c: &str| {
        w.codecs.iter().any(|x| x == c)
            || w.plays
                .iter()
                .any(|(x, with)| x == c || with.iter().any(|y| y == c))
    };
    if w.plays.is_empty() {
        return w.codecs.is_empty() || named(codec);
    }
    w.plays.iter().any(|(c, with)| {
        let here = container.split(',').any(|t| same(t) == same(c)) || same(&ext) == same(c);
        here && if with.is_empty() {
            // An m4a holds AAC or, unexpected by most players, ALAC: that one has to be named.
            same(c) != "m4a" || codec == "aac" || named(codec)
        } else {
            with.iter().any(|x| x == codec)
        }
    })
}

fn pick_target(w: &Want) -> &'static Target {
    let by = |name: &str| {
        let name = match name {
            "m4a" | "mp4" => "aac",
            n => n,
        };
        TARGETS.iter().find(|t| t.codec == name || t.format == name)
    };
    w.codecs
        .iter()
        .filter_map(|c| by(c))
        .next()
        .or_else(|| w.transcoding_container.as_deref().and_then(by))
        .unwrap_or(&TARGETS[0])
}

/// `GET|HEAD /Audio/{id}/universal`, `/Audio/{id}/stream[.ext]`.
pub async fn universal(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    play(st, id, None, m, a, h).await
}

pub async fn universal_ext(
    State(st): State<AppState>,
    Path((PId(id), ext)): Path<(PId, crate::ci::Word)>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    play(st, id, Some(ext.0.as_str()), m, a, h).await
}

async fn play(
    st: AppState,
    id: Id,
    ext: Option<&str>,
    m: Method,
    a: Authed,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    let mut w = wanted(&a, ext);
    // The person's cap outside the house (else the server's), as for films. Who may not convert
    // hears the file as it is, as over OpenSubsonic.
    if st.core.audio_conversion_allowed(&a.session) {
        let (s, local) = (a.session.clone(), a.local);
        let asked = w.max_bitrate.and_then(|b| u64::try_from(b).ok());
        let cap = blocking(&st.core, move |c| Ok(c.capped_bitrate(&s, local, asked))).await?;
        w.max_bitrate = cap.and_then(|b| i64::try_from(b).ok());
    }
    let (id, wanted_source) = {
        let named = a.query.id("mediasourceid")?;
        blocking(&st.core, move |c| c.media_path_id(id, named)).await?
    };
    a.grant_stream(id, wanted_source);
    let s = a.session.clone();
    let view = blocking(&st.core, move |c| c.item(&s, id)).await?;
    if !matches!(view.row.kind, ItemKind::Track | ItemKind::AudioBook) {
        return Err(ApiError(EngineError::NotFound));
    }
    let src = view
        .sources
        .iter()
        .find(|v| wanted_source.is_none_or(|w| v.file.id == w))
        .or(view.sources.first())
        .ok_or(ApiError(EngineError::NotFound))?;
    let info = src.info.as_ref();
    let audio = info.and_then(|i| i.streams.iter().find(|s| s.kind == Some(StreamKind::Audio)));
    // Fewer channels only when the song has more: none are made up.
    let channels = w
        .out_channels
        .filter(|n| {
            audio
                .and_then(|a| a.channels)
                .is_none_or(|c| i64::from(c) > *n)
        })
        .and_then(|n| u8::try_from(n).ok());
    // A sample rate the song keeps to anyway is no limit.
    let max_rate = w
        .out_sample_rate
        .filter(|n| {
            audio
                .and_then(|a| a.sample_rate)
                .is_none_or(|hz| i64::from(hz) > *n)
        })
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    // A cue sheet track is a slice of its album file: never the file as it is. Cutting it out runs
    // ffmpeg, so `cue_cut` answers the German "Cue-Alben brauchen die Umwandlung ..." error for a
    // person who may not convert.
    let cue = {
        let s = a.session.clone();
        let source = wanted_source;
        blocking(&st.core, move |c| c.cue_cut(&s, id, source)).await?
    };
    // `static=true` asks for the original: of a cue track that is its slice, as FLAC.
    if (cue.is_none()
        && direct_ok(
            &w,
            info.map_or("", |i| i.container.as_str()),
            &src.file.name,
            audio,
            info.and_then(|i| i.bitrate),
        ))
        || (cue.is_some() && w.force_direct)
    {
        return crate::stream::serve_audio(st, id, m, a, h).await;
    }
    // Transcode: the person's right decides. The server switch is about video only.
    if cue.is_none() && !st.core.audio_conversion_allowed(&a.session) {
        return Err(ApiError(EngineError::Forbidden));
    }
    // Nothing to convert with: the original file, as from Jellyfin without transcoding.
    if cue.is_none() && st.core.ffmpeg_path().is_none() {
        return crate::stream::serve_audio(st, id, m, a, h).await;
    }
    // `TranscodingProtocol=hls` (Finamp, Symfonium): a playlist whose segments the client can jump
    // into at any position; the transcode session restarts at the segment asked for.
    if cue.is_none()
        && a.query
            .get("transcodingprotocol")
            .is_some_and(|p| p.eq_ignore_ascii_case("hls"))
        && m != Method::HEAD
    {
        // Every place is taken: the song plays as it is rather than not at all.
        let rate = w.max_bitrate.and_then(|b| u32::try_from(b).ok());
        return match crate::hls::open_master(&st, id, &a, rate).await {
            Err(ApiError(EngineError::Busy { .. })) => {
                crate::stream::serve_audio(st, id, m, a, h).await
            }
            other => other,
        };
    }
    let ffmpeg = st.core.ffmpeg_path().ok_or_else(|| {
        ApiError(EngineError::invalid(
            "transcoding",
            "transcoding is not available",
        ))
    })?;
    let t = pick_target(&w);
    let q = Quality {
        kbps: w.kbps(t.codec),
        channels,
        max_rate: engine_ffmpeg::audio::rate_cap(t.codec, max_rate),
    };
    let copy_target = copy_target_for(&w, t);
    let mime = if w.start_ticks == 0 {
        copy_target.mime
    } else {
        t.mime
    };
    let mut res = Response::new(Body::empty());
    let hd = res.headers_mut();
    hd.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if m == Method::HEAD {
        // A HEAD never starts a copy; the size of a finished one is the `Content-Length` of the GET.
        hd.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        return Ok(res);
    }
    if w.start_ticks == 0 {
        let stem = match &cue {
            // The file is the whole album: the track is named by its title.
            Some((_, c)) => c
                .tags
                .iter()
                .find(|(k, _)| k == "title")
                .map_or("track", |(_, v)| v.as_str()),
            None => src
                .file
                .name
                .rsplit_once('.')
                .map_or(src.file.name.as_str(), |(s, _)| s),
        };
        let name = format!("{stem}.{}", copy_target.ext);
        let copy = |whole: bool| {
            serve_copy(
                &st.core,
                &a.session,
                &h,
                id,
                wanted_source,
                copy_target,
                q,
                name.clone(),
                whole,
            )
        };
        // A cue track has no playlist: it is a slice of its file.
        let mut made = copy(cue.is_none() && needs_length(&h)).await?;
        if matches!(made, Copy::Slow) {
            if let Some(res) = to_playlist(&st, id, &a, &w).await {
                return Ok(res);
            }
            made = copy(false).await?;
        }
        match made {
            Copy::Answer(res) => return Ok(res),
            // Every place stayed taken: the song plays as it is (a cue track has no such file).
            Copy::Busy if cue.is_none() => {
                return crate::stream::serve_audio(st, id, m, a, h).await;
            }
            Copy::Busy => return Err(ApiError(sound_busy())),
            // No cache or no room: the live pipe below.
            Copy::Uncached | Copy::Slow => {}
        }
    }
    let Some(slot) = sound_slot(&st.core, &a.session).await else {
        return if cue.is_none() {
            crate::stream::serve_audio(st, id, m, a, h).await
        } else {
            Err(ApiError(sound_busy()))
        };
    };
    let session = a.session.clone();
    let plan = blocking(&st.core, move |c| {
        c.stream(&session, id, wanted_source, None, None)
    })
    .await?;
    st.core.note_stream_activity();
    let body = spawn_cut(
        &ffmpeg,
        plan.file,
        cue.as_ref().map(|(_, c)| c),
        w.start_ticks / 10_000,
        t.lib,
        t.format,
        (t.codec != "flac").then_some(q.kbps),
        channels,
        q.max_rate,
        (slot, plan.in_use),
    )?;
    *res.body_mut() = while_allowed(body, plan.slot);
    *res.status_mut() = StatusCode::OK;
    Ok(res)
}

/// How long a request waits for a free place for its sound conversion.
const SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
const SLOT_POLL: std::time::Duration = std::time::Duration::from_millis(200);

fn sound_busy() -> EngineError {
    EngineError::Busy {
        retry_after: std::time::Duration::from_secs(10),
    }
}

/// A place for a live pipe, waited for up to [`SLOT_WAIT`].
async fn sound_slot(core: &engine_core::Core, session: &engine_core::Session) -> Option<SoundSlot> {
    let end = tokio::time::Instant::now() + SLOT_WAIT;
    loop {
        if let Some(s) = core.sound_slot(session) {
            return Some(s);
        }
        if tokio::time::Instant::now() >= end {
            return None;
        }
        tokio::time::sleep(SLOT_POLL).await;
    }
}

/// Starts ffmpeg on `file` (its stdin) and streams what it writes. With a `cut` only the slice
/// is read (a cue sheet track), `skip_ms` into it. When the client goes away the body is dropped
/// and its pipe with it, which ends the process; the `slot` is free again when it has ended.
#[allow(clippy::too_many_arguments)]
fn spawn_cut<S: Send + 'static>(
    ffmpeg: &std::path::Path,
    file: std::fs::File,
    cut: Option<&engine_ffmpeg::audio::Cut>,
    skip_ms: i64,
    lib: &str,
    format: &str,
    kbps: Option<u32>,
    channels: Option<u8>,
    max_rate: Option<u32>,
    slot: S,
) -> Result<Body, ApiError> {
    let (before, after) = engine_ffmpeg::audio::cut_args(cut, skip_ms);
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostats", "-vn", "-sn", "-dn"]);
    cmd.args(["-protocol_whitelist", "file,pipe", "-format_whitelist"]);
    cmd.arg(engine_ffmpeg::argv::AUDIO_FORMAT_WHITELIST);
    cmd.args(before);
    cmd.args(["-i", "/dev/stdin", "-map", "0:a:0", "-c:a", lib]);
    if let Some(k) = kbps {
        cmd.arg("-b:a").arg(format!("{k}k"));
    }
    if let Some(f) = engine_ffmpeg::audio::rate_filter(lib, max_rate) {
        cmd.arg("-af").arg(f);
    }
    if let Some(n) = channels {
        cmd.arg("-ac").arg(n.to_string());
    }
    cmd.args(after);
    cmd.args(["-f", format, "pipe:1"])
        .stdin(std::process::Stdio::from(file))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|_| ApiError(EngineError::Io("ffmpeg did not start".into())))?;
    output_of(child, slot)
}

/// What `child` writes, as a body. `slot` is free again when the process has ended.
fn output_of<S: Send + 'static>(
    mut child: tokio::process::Child,
    slot: S,
) -> Result<Body, ApiError> {
    use futures_util::StreamExt;
    let out = child
        .stdout
        .take()
        .ok_or_else(|| ApiError(EngineError::Io("ffmpeg has no output".into())))?;
    let (tell, ended) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let whole = child.wait().await.is_ok_and(|s| s.success());
        drop(slot);
        let _ = tell.send(whole);
    });
    // The answer names no length, so a process that failed must end it with an error.
    let end = futures_util::stream::once(async move {
        let whole = ended.await.unwrap_or(false);
        (!whole).then(|| Err(std::io::Error::other("the conversion broke off")))
    })
    .filter_map(std::future::ready);
    Ok(Body::from_stream(
        ReaderStream::with_capacity(out, 32 * 1024).chain(end),
    ))
}

/// The slice of an album file that a cue sheet track is, as FLAC (lossless, every player reads
/// it): for routes that serve the original file otherwise (Subsonic `stream`). `plan` is the
/// whole file's.
pub async fn cut_response(
    core: &engine_core::Core,
    session: &engine_core::Session,
    plan: engine_core::StreamPlan,
    cut: &engine_ffmpeg::audio::Cut,
) -> Result<Response, ApiError> {
    let ffmpeg = core.ffmpeg_path().ok_or_else(|| {
        ApiError(EngineError::invalid(
            "transcoding",
            "cutting a cue sheet track needs ffmpeg",
        ))
    })?;
    let slot = sound_slot(core, session)
        .await
        .ok_or_else(|| ApiError(sound_busy()))?;
    core.note_stream_activity();
    let body = spawn_cut(
        &ffmpeg,
        plan.file,
        Some(cut),
        0,
        "flac",
        "flac",
        None,
        None,
        None,
        slot,
    )?;
    let mut res = Response::new(while_allowed(body, plan.slot));
    let hd = res.headers_mut();
    hd.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/flac"));
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

/// How long a request for a part of a copy waits for the finished file, the only one that has parts.
const COPY_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
const COPY_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// The offline-copy target of a transcode: AAC goes into m4a (tags and cover survive) unless the
/// client names raw `aac`/`adts` as the transcoding container and lists no mp4 family container.
fn copy_target_for(w: &Want, t: &Target) -> &'static CopyTarget {
    let codec = if t.codec == "aac" {
        let wants_adts = w
            .transcoding_container
            .as_deref()
            .is_some_and(|c| c == "aac" || c == "adts");
        let mp4_family = w
            .plays
            .iter()
            .any(|(c, _)| matches!(c.as_str(), "m4a" | "mp4" | "m4b" | "mov"));
        if wants_adts && !mp4_family {
            "aac_adts"
        } else {
            "aac"
        }
    } else {
        t.codec
    };
    // Unknown codec: mp3, the first target.
    engine_ffmpeg::audio::copy_target(codec).unwrap_or(&engine_ffmpeg::audio::COPY_TARGETS[0])
}

/// What came of the request for a copy.
enum Copy {
    Answer(Response),
    /// The server cannot cache (no cache dir, storage cap).
    Uncached,
    /// Too many sound conversions ran for the whole wait.
    Busy,
    /// The copy takes longer and the player cannot read it while it grows ([`needs_length`]).
    Slow,
}

/// The client wants a part from somewhere inside, not the file from its start. The first bytes are
/// no such part: a player that probes with them is answered with the growing file from its start
/// (a server may ignore `Range`, RFC 9110 14.2).
fn wants_part(h: &HeaderMap) -> bool {
    h.get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|r| !r.trim().to_ascii_lowercase().starts_with("bytes=0-"))
}

/// Apple's player (AVPlayer names itself `AppleCoreMedia`) opens a file with `bytes=0-1` to learn
/// its length and gives up on an answer without one, be it a 200 or `bytes 0-1/*`.
fn needs_length(h: &HeaderMap) -> bool {
    h.get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("AppleCoreMedia"))
}

/// The way to the song as a playlist, which names its length at once and lets the player jump.
/// `None` when no playlist can be opened (every place taken).
async fn to_playlist(st: &AppState, id: Id, a: &Authed, w: &Want) -> Option<Response> {
    let rate = w
        .bitrate
        .or(w.max_bitrate)
        .and_then(|b| u32::try_from(b).ok());
    let to = crate::hls::song_address(st, id, a, rate).await.ok()?;
    let mut res = Response::new(Body::empty());
    *res.status_mut() = StatusCode::TEMPORARY_REDIRECT;
    let hd = res.headers_mut();
    hd.insert(header::LOCATION, HeaderValue::from_str(&to).ok()?);
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Some(res)
}

/// Is it time to send the copy while it grows?
async fn grows(
    client: &CopyClient,
    plan: &CopyPlan,
    part: bool,
    begin: tokio::time::Instant,
) -> bool {
    let Build::Running(ran) = client.build() else {
        return false;
    };
    let written = tokio::fs::metadata(&plan.part).await.map_or(0, |m| m.len());
    if part {
        return written > 0 && begin.elapsed() >= COPY_WAIT;
    }
    send_growing(ran, written, plan.expect)
}

/// Serves the cached copy: a finished one like a file (206 with `Content-Length`, `ETag`), one
/// still being written as a growing stream (Jellyfin's progressive answer, no length) as soon as
/// there is something to play and the end is not near ([`send_growing`]). The build ends when every
/// client that waits for it is gone (this future or its body dropped). `whole`: the client takes no
/// growing file, it gets [`Copy::Slow`] instead.
#[allow(clippy::too_many_arguments)]
async fn serve_copy(
    core: &engine_core::Core,
    session: &engine_core::Session,
    h: &HeaderMap,
    id: Id,
    source: Option<Id>,
    t: &'static CopyTarget,
    q: Quality,
    name: String,
    whole: bool,
) -> Result<Copy, ApiError> {
    let plan = {
        let s = session.clone();
        blocking(core, move |c| c.audio_copy_plan(&s, id, source, t, q)).await?
    };
    let Some(plan) = plan else {
        return Ok(Copy::Uncached);
    };
    let client = core.copy_client(&plan.done);
    let part = wants_part(h);
    let begin = tokio::time::Instant::now();
    let outcome = loop {
        let (c2, s) = (core.clone(), session.clone());
        let mut job = tokio::task::spawn_blocking(move || c2.audio_copy(&s, id, source, t, q));
        let outcome = loop {
            match tokio::time::timeout(COPY_POLL, &mut job).await {
                Ok(joined) => {
                    break joined
                        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
                        .map_err(ApiError)?;
                }
                Err(_) if grows(&client, &plan, part, begin).await => {
                    break AudioCopy::Building {
                        part: plan.part.clone(),
                        done: plan.done.clone(),
                    };
                }
                Err(_) => {}
            }
        };
        match &outcome {
            AudioCopy::Busy if begin.elapsed() < SLOT_WAIT => tokio::time::sleep(SLOT_POLL).await,
            // Another request writes it.
            AudioCopy::Building { .. } if !grows(&client, &plan, part, begin).await => {
                tokio::time::sleep(COPY_POLL).await
            }
            _ => break outcome,
        }
    };
    core.note_stream_activity();
    let running = Some(core.running_item(session, id));
    match outcome {
        AudioCopy::Uncached => Ok(Copy::Uncached),
        AudioCopy::Busy => Ok(Copy::Busy),
        AudioCopy::Ready(path) => {
            let hdr =
                |k: header::HeaderName| h.get(k).and_then(|v| v.to_str().ok()).map(str::to_owned);
            let (range, inm, if_range) = (
                hdr(header::RANGE),
                hdr(header::IF_NONE_MATCH),
                hdr(header::IF_RANGE),
            );
            let mime = t.mime;
            let mut plan = blocking(core, move |c| {
                c.stream_copy(&path, name, mime, range.as_deref(), inm.as_deref())
            })
            .await?;
            plan.slot = running;
            let opts = crate::stream::Opts {
                if_range,
                download: false,
            };
            let mut res = crate::stream::respond_with(plan, &opts)
                .await
                .map_err(ApiError)?;
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=0, must-revalidate"),
            );
            Ok(Copy::Answer(res))
        }
        AudioCopy::Building { .. } if whole => Ok(Copy::Slow),
        AudioCopy::Building { .. } => {
            let body = growing_body(plan, client);
            let mut res = Response::new(while_allowed(body, running));
            let hd = res.headers_mut();
            hd.insert(header::CONTENT_TYPE, HeaderValue::from_static(t.mime));
            hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            // As from Jellyfin: no parts of a file that is not finished.
            hd.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
            *res.status_mut() = StatusCode::OK;
            Ok(Copy::Answer(res))
        }
    }
}

/// The bytes of a copy as ffmpeg writes them: reads `part` (the renamed inode stays readable),
/// waits at its end while the build runs, stops when the copy is done and everything was read. A
/// build that fails breaks the answer off, so half a song never passes for a whole one.
fn growing_body(plan: CopyPlan, client: CopyClient) -> Body {
    use tokio::io::AsyncReadExt;
    struct St {
        file: tokio::fs::File,
        plan: CopyPlan,
        idle: u32,
        /// Dropped with the body: the client is gone.
        client: CopyClient,
    }
    let broken = || std::io::Error::other("the conversion failed");
    let first = async move {
        let file = match tokio::fs::File::open(&plan.part).await {
            Ok(f) => f,
            // Done since the last look.
            Err(_) => tokio::fs::File::open(&plan.done).await?,
        };
        Ok::<_, std::io::Error>(St {
            file,
            plan,
            idle: 0,
            client,
        })
    };
    let read = move |mut s: St| async move {
        loop {
            // Asked before the read: what is written before the end is read below.
            let build = s.client.build();
            let mut buf = vec![0u8; 64 * 1024];
            let n = s.file.read(&mut buf).await?;
            if n > 0 {
                s.idle = 0;
                buf.truncate(n);
                return Ok(Some((axum::body::Bytes::from(buf), s)));
            }
            match build {
                Build::Done => return Ok(None),
                Build::Failed | Build::None => return Err(broken()),
                // The file was given up for a second try (`transcode_copy_stop`): its start is sent.
                Build::Running(_) if replaced(&s.file).await && !s.plan.done.is_file() => {
                    return Err(broken());
                }
                // An hour at the end of the file without progress is a dead build.
                Build::Running(_) if s.idle > 36_000 => return Err(broken()),
                Build::Running(_) => {}
            }
            s.idle += 1;
            tokio::time::sleep(COPY_POLL).await;
        }
    };
    use futures_util::TryStreamExt;
    Body::from_stream(
        futures_util::stream::once(first)
            .map_ok(move |s| futures_util::stream::try_unfold(s, read))
            .try_flatten(),
    )
}

/// The open file has no name any more.
async fn replaced(f: &tokio::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    f.metadata().await.is_ok_and(|m| m.nlink() == 0)
}

/// A converted copy of a track for a route that serves the original otherwise (OpenSubsonic
/// `stream?maxBitRate&format`): the same cached copy as the Jellyfin route. `codec` is the wanted
/// codec or container name (`mp3`, `opus`, `aac`, `flac` ...; unknown falls back to mp3).
/// The caller has checked `Core::audio_conversion_allowed`. `None` when the server cannot cache
/// (no cache dir, storage cap) or too many conversions run: then the caller serves the original.
pub async fn converted_copy_response(
    core: &engine_core::Core,
    session: &engine_core::Session,
    id: Id,
    codec: &str,
    kbps: u32,
    stem: &str,
    h: &HeaderMap,
) -> Result<Option<Response>, ApiError> {
    let t =
        engine_ffmpeg::audio::copy_target(codec).unwrap_or(&engine_ffmpeg::audio::COPY_TARGETS[0]);
    let kbps = kbps.clamp(32, if t.codec == "opus" { 256 } else { 320 });
    let copy = serve_copy(
        core,
        session,
        h,
        id,
        None,
        t,
        kbps.into(),
        format!("{stem}.{}", t.ext),
        false,
    )
    .await?;
    Ok(match copy {
        Copy::Answer(res) => Some(res),
        Copy::Uncached | Copy::Busy | Copy::Slow => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// There is no length in the head of such an answer: without an error a player takes the piece
    /// it got for the whole song.
    #[tokio::test]
    async fn a_song_whose_conversion_broke_off_does_not_end_like_a_whole_one() {
        let body = |script: &str| {
            let child = tokio::process::Command::new("sh")
                .args(["-c", script])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            output_of(child, ()).ok().unwrap()
        };
        let whole = axum::body::to_bytes(body("printf abc"), 100).await;
        assert_eq!(&whole.unwrap()[..], b"abc");
        let cut = axum::body::to_bytes(body("printf abc; exit 1"), 100).await;
        assert!(cut.is_err());
    }

    /// The live pipe reads what a song may be, whatever the file is called, and nothing else.
    #[tokio::test]
    async fn the_live_pipe_reads_songs_only() {
        let dir = tempfile::tempdir().unwrap();
        let have = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !have {
            assert_ne!(
                std::env::var("ENGINE_TEST_FFMPEG").as_deref(),
                Ok("required")
            );
            return;
        }
        for (ext, song) in [
            ("flac", true),
            ("mp3", true),
            ("m4a", true),
            ("ogg", true),
            ("wav", true),
            ("aiff", true),
            ("wv", true),
            ("tta", true),
            ("wma", true),
            ("au", false),
        ] {
            let made = dir.path().join(format!("made.{ext}"));
            let ok = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=1"])
                .arg(&made)
                .status()
                .unwrap();
            assert!(ok.success(), "{ext}");
            let body = spawn_cut(
                std::path::Path::new("ffmpeg"),
                std::fs::File::open(&made).unwrap(),
                None,
                0,
                "flac",
                "flac",
                None,
                None,
                None,
                (),
            )
            .ok()
            .unwrap();
            let got = axum::body::to_bytes(body, 10 << 20).await;
            assert_eq!(got.is_ok_and(|b| b.len() > 1000), song, "{ext}");
        }
    }
}
