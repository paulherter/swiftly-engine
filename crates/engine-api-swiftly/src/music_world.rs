//! Music outside the library, next to the own one: charts, popular songs of an artist, songs found by
//! a search, similar artists and suggestions. What the library holds comes as a track that plays, the
//! rest with what its button may ask for. For people who may request, while a service is connected
//! (`music_switch`). An outside source that is away makes a row empty, never an error on a page.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use axum::routing::get;
use engine_core::{Core, ItemView, Session};
use engine_domain::music_requests::{
    ChartRange, KnownBy, MusicArtistHit, OutSong, SongCatalog, song_key,
};
use engine_domain::outside_match::version_of;
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, Provider, SortField, SortOrder};
use engine_requests::SongFlags;
use serde::{Deserialize, Serialize};
use swiftly_proto::v1::music::{Cover, Ref, TrackRow};

use crate::error::ApiError;
use crate::extract::{Authed, V1Path, V1Query};
use crate::music_api::{Who, fetch_all, first_cover, mbid_of, rows_map, who};
use crate::music_requests::{MbidPath, Svc, actor, blk, mbid_of as checked_mbid, svc};
use crate::{Entry, V1State, blocking};

type Source = Option<Extension<Arc<dyn SongCatalog>>>;

/// Most artists of the library.
const ARTISTS_MAX: usize = 50_000;
/// Most songs of one library artist that are compared by name.
const SONGS_OF_ONE: usize = 3_000;
/// So long the page of an artist waits for the songs from outside before it shows those of the library.
const AT_ONCE: Duration = Duration::from_millis(150);
/// The same when the library has none.
const FIRST: Duration = Duration::from_secs(4);
/// When to ask again for what is being read.
const SOON: Duration = Duration::from_secs(2);
/// From how many artists a person hears the suggestions are made, and how many they get.
const LIKED: usize = 5;
const SUGGESTIONS: usize = 20;
/// The most played songs that say whom somebody hears.
const PLAYED: u32 = 300;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/music-requests/charts", &["GET"], get(charts)),
        ("/music-requests/suggestions", &["GET"], get(suggestions)),
        ("/music-requests/songs", &["GET"], get(find)),
        ("/music-requests/songs/{mbid}", &["GET"], get(song)),
        (
            "/music-requests/artists/{mbid}/songs",
            &["GET"],
            get(popular),
        ),
        (
            "/music-requests/artists/{mbid}/similar",
            &["GET"],
            get(similar),
        ),
        ("/music-requests/people/{id}", &["GET"], get(person)),
    ]
}

// ---- answers ----

/// Somebody on an outside song.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    #[serde(skip_serializing_if = "Option::is_none")]
    mbid: Option<String>,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_artist_id: Option<Id>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Song {
    mbid: String,
    title: String,
    artists: Vec<Person>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    /// The cover of its release, once that is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    cover_url: Option<String>,
    /// Another one, surely there, for when `coverUrl` has no picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    cover_fallback_url: Option<String>,
    /// The song in the library, ready to play.
    #[serde(skip_serializing_if = "Option::is_none")]
    track: Option<TrackRow>,
    #[serde(flatten)]
    flags: SongFlags,
}

/// How an outside source answered.
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Answered {
    /// False: switched off on this server.
    available: bool,
    /// The source cannot be reached and nothing older is kept.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    away: bool,
    /// The first answer is on its way: ask again after this many seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_secs: Option<u64>,
    /// These are the first ones, the order may still change; only for who asks with `parts=true`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
}

#[derive(Serialize)]
struct Row<T> {
    #[serde(flatten)]
    how: Answered,
    items: Vec<T>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtistTile {
    mbid: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    disambiguation: Option<String>,
    in_library: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_artist_id: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cover: Option<Cover>,
    #[serde(skip_serializing_if = "Option::is_none")]
    picture_url: Option<String>,
    /// Suggestions only: the artist of the person this one is close to.
    #[serde(skip_serializing_if = "Option::is_none")]
    because: Option<Ref>,
}

/// The answer of a source and how it went. Only a wrong question stays an error.
fn taken<T: Default>(got: engine_domain::Result<T>) -> Result<(T, Answered), ApiError> {
    let mut how = Answered {
        available: true,
        ..Answered::default()
    };
    match got {
        Ok(v) => return Ok((v, how)),
        Err(EngineError::Busy { retry_after } | EngineError::Overloaded { retry_after }) => {
            how.retry_after_secs = Some(retry_after.as_secs().max(1));
        }
        Err(e @ EngineError::Invalid { .. }) => return Err(ApiError(e)),
        Err(_) => how.away = true,
    }
    Ok((T::default(), how))
}

// ---- what is here ----

struct Mine {
    id: Id,
    cover: Option<Cover>,
}

/// The artists the person sees: by MusicBrainz id, and by name those whose files carry none.
#[derive(Default)]
struct Mines {
    ids: HashMap<String, Mine>,
    /// `None`: two of that name.
    names: HashMap<String, Option<Mine>>,
}

impl Mines {
    /// An id is the artist. The name decides only for somebody who comes without one.
    fn of(&self, mbid: Option<&str>, name: &str) -> Option<&Mine> {
        match mbid.filter(|m| !m.is_empty()) {
            Some(m) => self.ids.get(&m.to_ascii_lowercase()),
            None => self.names.get(&engine_core::artist_key(name))?.as_ref(),
        }
    }
}

fn my_artists(c: &Core, s: &Session) -> Result<Mines, EngineError> {
    let q = ItemQuery {
        kinds: vec![ItemKind::Artist],
        recursive: true,
        ..ItemQuery::default()
    };
    let mut all = Mines::default();
    for v in &fetch_all(c, s, &q, false, ARTISTS_MAX)? {
        let mine = Mine {
            id: v.row.id,
            cover: first_cover(v.row.id, v),
        };
        match mbid_of(v, Provider::MusicBrainzArtist) {
            Some(m) => {
                all.ids.insert(m.to_ascii_lowercase(), mine);
            }
            None => {
                all.names
                    .entry(engine_core::artist_key(&v.row.title))
                    .and_modify(|m| *m = None)
                    .or_insert(Some(mine));
            }
        }
    }
    Ok(all)
}

/// How well a track of the library fits an outside song of the same name; less is better. `None`: it
/// is another recording. The recording id is certain, then the release it is on, then the length.
fn fit(v: &ItemView, song: &OutSong) -> Option<(u8, u64)> {
    if mbid_of(v, Provider::MusicBrainzRecording)
        .is_some_and(|m| m.eq_ignore_ascii_case(&song.mbid))
    {
        return Some((0, 0));
    }
    if song_key(&v.row.title) != song_key(&song.title) {
        return None;
    }
    let album = v
        .music
        .as_ref()
        .and_then(|m| m.album.as_ref())
        .map_or("", |(_, name)| name.as_str());
    let release = song.on.as_ref().map(|r| r.title.as_str());
    let same = release.is_some_and(|r| song_key(r) == song_key(album));
    if !same && is_live(album) && !is_live(&song.title) && !release.is_some_and(is_live) {
        return None;
    }
    let mine = v.row.runtime_ms.and_then(|l| u64::try_from(l).ok());
    let apart = match (mine.filter(|l| *l > 0), song.duration_ms) {
        (Some(a), Some(b)) => a.abs_diff(b),
        _ => 0,
    };
    // A single is cut shorter than the album has it. More than that is another recording.
    let near = apart <= (song.duration_ms.unwrap_or(0) / 4).max(20_000);
    near.then_some((if same { 1 } else { 2 }, apart))
}

fn is_live(name: &str) -> bool {
    let n = format!(" {} ", name.to_lowercase());
    [
        "live at ",
        "live in ",
        "live from ",
        "live on ",
        "(live",
        "[live",
        " - live",
        "unplugged",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// Finds outside songs among the tracks the person sees: by recording id, or by the name of the song
/// under its artist ([`fit`]). A name alone never counts.
fn my_tracks(
    c: &Core,
    s: &Session,
    songs: &[OutSong],
    flags: &[SongFlags],
    artists: &Mines,
) -> Result<HashMap<usize, TrackRow>, EngineError> {
    let mut wanted: HashMap<Id, Vec<usize>> = HashMap::new();
    for (i, song) in songs.iter().enumerate() {
        for p in &song.artists {
            if let Some(m) = artists.of(p.mbid.as_deref(), &p.name) {
                wanted.entry(m.id).or_default().push(i);
            }
        }
    }
    let tracks = |q: ItemQuery| {
        let q = ItemQuery {
            kinds: vec![ItemKind::Track],
            recursive: true,
            ..q
        };
        fetch_all(c, s, &q, false, SONGS_OF_ONE)
    };
    let mut found: HashMap<usize, ((u8, u64), Id)> = HashMap::new();
    let mut take = |i: usize, have: &[ItemView], only_id: bool| {
        let best = have
            .iter()
            .filter_map(|v| Some((fit(v, &songs[i])?, v.row.id)))
            .filter(|(f, _)| !only_id || f.0 == 0)
            .min_by_key(|(f, _)| *f);
        if let Some(b) = best
            && found.get(&i).is_none_or(|old| b.0 < old.0)
        {
            found.insert(i, b);
        }
    };
    for (artist, places) in wanted {
        let have = tracks(ItemQuery {
            parent: Some(artist),
            ..ItemQuery::default()
        })?;
        for i in places {
            take(i, &have, false);
        }
    }
    // On a sampler, under another artist: the id says it is there.
    for (i, song) in songs.iter().enumerate() {
        if flags[i].here {
            let have = tracks(ItemQuery {
                search: Some(song.title.clone()),
                ..ItemQuery::default()
            })?;
            take(i, &have, true);
        }
    }
    let ids: Vec<Id> = found.values().map(|f| f.1).collect();
    let rows = rows_map(c, s, &ids)?;
    Ok(found
        .into_iter()
        .filter_map(|(i, (_, id))| Some((i, rows.get(&id)?.clone())))
        .collect())
}

/// Of these items the ones the person may open. An id from the request side knows no person.
pub(crate) fn openable(
    c: &Core,
    s: &Session,
    ids: impl Iterator<Item = String>,
) -> Result<HashSet<String>, EngineError> {
    let ids: Vec<Id> = ids.filter_map(|i| i.parse().ok()).collect();
    let mut out = HashSet::new();
    for some in ids.chunks(ItemQuery::MAX_LIMIT as usize) {
        let q = ItemQuery {
            ids: some.to_vec(),
            kinds: vec![ItemKind::Album, ItemKind::Artist],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        out.extend(
            c.items_ex(s, q, false)?
                .items
                .iter()
                .map(|v| v.row.id.to_string()),
        );
    }
    Ok(out)
}

fn picture_url(mbid: &str) -> String {
    format!("/swiftly/v1/music/artist-picture/{mbid}")
}

/// The cover of the album a song first came on, else of the release that brings it. The one the
/// statistics name is surely there, but it may be a sampler: it stands in.
fn covers_of(song: &OutSong) -> (Option<String>, Option<String>) {
    let group = |g: &String| format!("/swiftly/v1/music/cover/release-group/{g}");
    let sure = song.cover.as_ref();
    let sure = sure.map(|r| format!("/swiftly/v1/music/cover/release/{r}"));
    let on = song.on.as_ref();
    let plain = on.filter(|r| r.grade < 2 || sure.is_none());
    let own = song.album.as_ref().or(plain.map(|r| &r.mbid)).map(group);
    match own {
        Some(own) => (Some(own), sure),
        None => (sure, None),
    }
}

/// Outside songs as the person reads them.
async fn songs_for(
    st: &V1State,
    a: &Authed,
    music: engine_requests::MusicRequests,
    songs: Vec<OutSong>,
) -> Result<Vec<Song>, ApiError> {
    if songs.is_empty() {
        return Ok(Vec::new());
    }
    let who = actor(a);
    let (songs, flags) = blk(&music, move |m| {
        let f = m.flag_songs(&who, &songs);
        Ok((songs, f))
    })
    .await?;
    let s = a.session.clone();
    blocking(&st.core, move |c| {
        let artists = my_artists(c, &s)?;
        let mut tracks = my_tracks(c, &s, &songs, &flags, &artists)?;
        let albums = flags.iter().filter_map(|f| f.library_album_id.clone());
        let open = openable(c, &s, albums)?;
        Ok(songs
            .into_iter()
            .zip(flags)
            .enumerate()
            .map(|(i, (song, mut flags))| {
                let track = tracks.remove(&i);
                if track.is_some() {
                    flags = SongFlags::default();
                }
                flags.library_album_id = flags.library_album_id.filter(|i| open.contains(i));
                let (cover_url, cover_fallback_url) = covers_of(&song);
                Song {
                    cover_url,
                    cover_fallback_url,
                    artists: song
                        .artists
                        .into_iter()
                        .map(|p| Person {
                            library_artist_id: artists.of(p.mbid.as_deref(), &p.name).map(|m| m.id),
                            mbid: p.mbid,
                            name: p.name,
                        })
                        .collect(),
                    mbid: song.mbid,
                    title: song.title,
                    duration_ms: song.duration_ms,
                    track,
                    flags,
                }
            })
            .collect())
    })
    .await
}

/// The service and the source, for somebody who may request.
async fn may(a: &Authed, s: Svc) -> Result<engine_requests::MusicRequests, ApiError> {
    let (s, who) = (svc(s)?, actor(a));
    blk(&s, move |s| s.may_search(&who)).await?;
    Ok(s)
}

type SongRow = Result<Json<Row<Song>>, ApiError>;

async fn song_row(
    st: &V1State,
    a: &Authed,
    music: engine_requests::MusicRequests,
    got: engine_domain::Result<Vec<OutSong>>,
    limit: usize,
) -> SongRow {
    let (mut songs, how) = taken(got)?;
    songs.truncate(limit);
    let items = songs_for(st, a, music, songs).await?;
    Ok(Json(Row { how, items }))
}

/// Nobody outside says how old one has to be for a song or an artist. An account with an age limit
/// therefore gets no charts and no suggestions, whatever the page asks for.
pub(crate) fn has_age_limit(s: &Session) -> bool {
    s.user.policy.visibility().max_age.is_some()
}

fn switched_off<T>() -> Json<Row<T>> {
    Json(Row {
        how: Answered::default(),
        items: Vec::new(),
    })
}

// ---- routes ----

#[derive(Deserialize)]
struct ChartParams {
    #[serde(default)]
    range: ChartRange,
    limit: Option<usize>,
}

/// `GET /music-requests/charts?range=week|month|year|all_time&limit=`: what is heard most in the world
/// (ListenBrainz), at most two songs of one artist.
async fn charts(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Query(p): V1Query<ChartParams>,
) -> SongRow {
    let music = may(&a, s).await?;
    let Some(Extension(src)) = src.filter(|_| !has_age_limit(&a.session)) else {
        return Ok(switched_off());
    };
    let got = src.charts(p.range).await;
    song_row(&st, &a, music, got, p.limit.unwrap_or(50).clamp(1, 50)).await
}

#[derive(Deserialize)]
struct FindParams {
    q: String,
    #[serde(default)]
    parts: bool,
}

/// `GET /music-requests/songs?q=`: songs by title and artist, the one that is meant first. With `parts=true`
/// it does not wait for the slower source: `partial` and `retryAfterSecs` say that there is more to come.
async fn find(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Query(p): V1Query<FindParams>,
) -> SongRow {
    let music = may(&a, s).await?;
    let Some(Extension(src)) = src else {
        return Ok(switched_off());
    };
    if !p.parts {
        return song_row(&st, &a, music, src.find(&p.q).await, 20).await;
    }
    let (got, whole) = match src.find_so_far(&p.q).await {
        Ok(now) => (Ok(now.songs), now.whole),
        Err(e) => (Err(e), true),
    };
    let mut row = song_row(&st, &a, music, got, 20).await?;
    if !whole {
        row.0.how.partial = true;
        row.0.how.retry_after_secs = Some(SOON.as_secs());
    }
    Ok(row)
}

/// `GET /music-requests/songs/{mbid}`: one song with the release its button asks for. The charts know
/// that only once somebody looked. 404 for an unknown song.
async fn song(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
) -> Result<Json<Song>, ApiError> {
    let music = may(&a, s).await?;
    let id = checked_mbid(&id)?;
    let missing = || ApiError(EngineError::NotFound);
    let Extension(src) = src.ok_or_else(missing)?;
    // The pause after a failed call is not the person's doing: "too many tries" would be wrong here.
    let away = |e| match e {
        EngineError::Busy { .. } => EngineError::External {
            provider: "musicbrainz".into(),
        },
        e => e,
    };
    let found = src.song(&id).await.map_err(|e| ApiError(away(e)))?;
    let songs = songs_for(&st, &a, music, found.into_iter().collect()).await?;
    songs.into_iter().next().map(Json).ok_or_else(missing)
}

/// How many songs of an artist are shown.
const MOST_HEARD: usize = 10;

/// The songs of a library artist, the ones the person plays most first, each once and no other versions
/// of it. For when nobody outside says which are heard most.
fn library_songs(c: &Core, s: &Session, mbid: &str) -> Result<Vec<Song>, EngineError> {
    let artists = my_artists(c, s)?;
    let Some(artist) = artists.ids.get(mbid) else {
        return Ok(Vec::new());
    };
    let q = ItemQuery {
        kinds: vec![ItemKind::Track],
        parent: Some(artist.id),
        recursive: true,
        sort: vec![(SortField::PlayCount, SortOrder::Descending)],
        ..ItemQuery::default()
    };
    let all = fetch_all(c, s, &q, false, SONGS_OF_ONE)?;
    let itself: HashSet<String> = all
        .iter()
        .filter(|v| version_of(&v.row.title).is_none())
        .map(|v| song_key(&v.row.title))
        .collect();
    let mut seen = HashSet::new();
    let some: Vec<&ItemView> = all
        .iter()
        .filter(|v| {
            let of = version_of(&v.row.title);
            let other = of.as_ref().is_some_and(|k| itself.contains(k));
            !other && seen.insert(of.unwrap_or_else(|| song_key(&v.row.title)))
        })
        .take(MOST_HEARD)
        .collect();
    let ids: Vec<Id> = some.iter().map(|v| v.row.id).collect();
    let mut rows = rows_map(c, s, &ids)?;
    Ok(some
        .into_iter()
        .filter_map(|v| {
            let track = rows.remove(&v.row.id)?;
            let person = |r: &Ref| Person {
                mbid: None,
                name: r.name.clone(),
                library_artist_id: Some(r.id),
            };
            Some(Song {
                // A file without the id of its recording is known by its own.
                mbid: mbid_of(v, Provider::MusicBrainzRecording)
                    .map_or_else(|| v.row.id.to_string(), |m| m.to_ascii_lowercase()),
                title: track.title.clone(),
                artists: track.artists.iter().map(person).collect(),
                duration_ms: track.duration_ms.and_then(|d| u64::try_from(d).ok()),
                cover_url: None,
                cover_fallback_url: None,
                track: Some(track),
                flags: SongFlags::default(),
            })
        })
        .collect())
}

#[derive(Deserialize)]
struct PopularParams {
    #[serde(default)]
    parts: bool,
}

async fn no_songs_here(st: &V1State, a: &Authed, id: &str) -> Result<bool, ApiError> {
    let (s, id) = (a.session.clone(), id.to_owned());
    let songs = blocking(&st.core, move |c| library_songs(c, &s, &id)).await?;
    Ok(songs.is_empty())
}

/// `GET /music-requests/artists/{mbid}/songs`: the songs of an artist that are heard most. Nobody
/// outside answers: the songs of the library. With `parts=true` the first ones come before the rest is
/// read, and the songs of the library while there are none: `partial` and `retryAfterSecs` say so.
async fn popular(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
    V1Query(p): V1Query<PopularParams>,
) -> SongRow {
    let music = may(&a, s).await?;
    let id = checked_mbid(&id)?;
    let Some(Extension(src)) = src else {
        return Ok(switched_off());
    };
    let (got, whole) = if p.parts {
        match tokio::time::timeout(AT_ONCE, src.popular_so_far(&id)).await {
            Ok(Ok(now)) => (Ok(now.songs), now.whole),
            Ok(Err(e)) => (Err(e), true),
            // The asking goes on without us. With nothing of the library to show the first ones are worth a wait.
            Err(_) if no_songs_here(&st, &a, &id).await? => {
                match tokio::time::timeout(FIRST, src.popular_so_far(&id)).await {
                    Ok(Ok(now)) => (Ok(now.songs), now.whole),
                    Ok(Err(e)) => (Err(e), true),
                    Err(_) => (Err(EngineError::Busy { retry_after: SOON }), false),
                }
            }
            Err(_) => (Err(EngineError::Busy { retry_after: SOON }), false),
        }
    } else {
        (src.popular(&id).await, true)
    };
    let (songs, mut how) = taken(got)?;
    if !whole {
        how.partial = true;
        how.retry_after_secs = Some(SOON.as_secs());
    }
    if songs.is_empty() && (p.parts || how.retry_after_secs.is_none()) {
        let s = a.session.clone();
        let items = blocking(&st.core, move |c| library_songs(c, &s, &id)).await?;
        if !items.is_empty() {
            how.away = false;
            how.partial = how.retry_after_secs.is_some();
        }
        return Ok(Json(Row { how, items }));
    }
    let songs = songs.into_iter().take(MOST_HEARD).collect();
    let items = songs_for(&st, &a, music, songs).await?;
    Ok(Json(Row { how, items }))
}

fn tile(hit: MusicArtistHit, mine: &Mines, because: Option<Ref>) -> ArtistTile {
    let here = mine.of(Some(&hit.mbid), &hit.name);
    ArtistTile {
        in_library: here.is_some(),
        library_artist_id: here.map(|m| m.id),
        cover: here.and_then(|m| m.cover.clone()),
        picture_url: here.is_none().then(|| picture_url(&hit.mbid)),
        mbid: hit.mbid,
        name: hit.name,
        disambiguation: hit.disambiguation,
        because,
    }
}

/// `GET /music-requests/artists/{mbid}/similar`: who is heard by the same people, closest first.
async fn similar(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
) -> Result<Json<Row<ArtistTile>>, ApiError> {
    may(&a, s).await?;
    let id = checked_mbid(&id)?;
    let Some(Extension(src)) = src.filter(|s| s.0.knows_similar()) else {
        return Ok(switched_off());
    };
    let (hits, how) = taken(src.similar(&id).await)?;
    let s = a.session.clone();
    let items = blocking(&st.core, move |c| {
        let mine = my_artists(c, &s)?;
        Ok(hits
            .into_iter()
            .take(SUGGESTIONS)
            .map(|h| tile(h, &mine, None))
            .collect())
    })
    .await?;
    Ok(Json(Row { how, items }))
}

/// The artists a person hears most, most first: by plays, then the ones they follow, then the ones that came last.
fn liked(c: &Core, s: &Session) -> Result<Vec<(String, Ref)>, EngineError> {
    let played = c.items_ex(
        s,
        ItemQuery {
            kinds: vec![ItemKind::Track],
            recursive: true,
            is_played: Some(true),
            sort: vec![(SortField::PlayCount, SortOrder::Descending)],
            limit: PLAYED,
            ..ItemQuery::default()
        },
        false,
    )?;
    let mut plays: HashMap<Id, u64> = HashMap::new();
    for v in &played.items {
        if let Some((id, _)) = v.music.as_ref().and_then(|m| m.artist.as_ref()) {
            *plays.entry(*id).or_default() += v
                .data
                .as_ref()
                .map_or(1, |d| u64::from(d.play_count.max(1)));
        }
    }
    let mut order: Vec<(Id, u64)> = plays.into_iter().collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut ids: Vec<Id> = order.into_iter().map(|(id, _)| id).take(50).collect();
    if let Ok(more) = c.followed_artists(s) {
        ids.extend(more.iter().map(|v| v.row.id));
    }
    let newest = c.items_ex(
        s,
        ItemQuery {
            kinds: vec![ItemKind::Artist],
            recursive: true,
            sort: vec![(SortField::DateCreated, SortOrder::Descending)],
            limit: 50,
            ..ItemQuery::default()
        },
        false,
    )?;
    ids.extend(newest.items.iter().map(|v| v.row.id));
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    ids.truncate(200);
    let rows = c.items_ex(
        s,
        ItemQuery {
            ids: ids.clone(),
            kinds: vec![ItemKind::Artist],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        },
        false,
    )?;
    let by: HashMap<Id, _> = rows.items.iter().map(|v| (v.row.id, v)).collect();
    Ok(ids
        .iter()
        .filter_map(|id| {
            let v = by.get(id)?;
            Some((
                mbid_of(v, Provider::MusicBrainzArtist)?.to_ascii_lowercase(),
                Ref {
                    id: *id,
                    name: v.row.title.clone(),
                },
            ))
        })
        .take(LIKED)
        .collect())
}

/// `GET /music-requests/suggestions`: artists the library does not hold, close to the ones the person
/// hears most. Only the ids of those artists go out, never who asks; the answers are kept per artist.
async fn suggestions(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
) -> Result<Json<Row<ArtistTile>>, ApiError> {
    may(&a, s).await?;
    let src = src.filter(|s| s.0.knows_similar() && !has_age_limit(&a.session));
    let Some(Extension(src)) = src else {
        return Ok(switched_off());
    };
    let s = a.session.clone();
    let (mine, liked) =
        blocking(&st.core, move |c| Ok((my_artists(c, &s)?, liked(c, &s)?))).await?;
    let mut how = Answered {
        available: true,
        ..Answered::default()
    };
    // Who is close to several of them comes first, then who is closest to one.
    let mut best: HashMap<String, (f64, MusicArtistHit, Ref)> = HashMap::new();
    for (n, (mbid, name)) in liked.into_iter().enumerate() {
        let (hits, one) = taken(src.similar(&mbid).await)?;
        for (place, hit) in hits.into_iter().enumerate() {
            let key = hit.mbid.to_ascii_lowercase();
            if mine.of(Some(&key), &hit.name).is_some() {
                continue;
            }
            let worth = 1.0 / ((n + 2) as f64 * (place + 3) as f64);
            best.entry(key)
                .and_modify(|b| b.0 += worth)
                .or_insert_with(|| (worth, hit, name.clone()));
        }
        // One source for all of them: when it is away or busy, the next one would only wait too.
        if one.away || one.retry_after_secs.is_some() {
            how = one;
            break;
        }
    }
    let mut order: Vec<_> = best.into_values().collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let items = order
        .into_iter()
        .take(SUGGESTIONS)
        .map(|(_, hit, name)| tile(hit, &mine, Some(name)))
        .collect();
    Ok(Json(Row { how, items }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    /// `None`: nobody by that name on that song, or more than one.
    mbid: Option<String>,
    #[serde(flatten)]
    how: Answered,
}

/// Songs that name their recording and are asked about, one question each.
const RECORDINGS: usize = 3;
/// What the library knows of somebody, to tell them from others of the same name.
const KNOWN_BY: u32 = 200;

/// `GET /music-requests/people/{id}`: the MusicBrainz id behind an artist of the library or a guest on
/// a song, for the outside half of their page. Without an id in the tags what the library has of them
/// tells who it is ([`KnownBy`]): a name alone may belong to several, and then nobody is named.
async fn person(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    src: Source,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Found>, ApiError> {
    may(&a, s).await?;
    let s = a.session.clone();
    let (known, name, recordings, by) = blocking(&st.core, move |c| {
        let below = |id: Id, kind: ItemKind| {
            let q = ItemQuery {
                parent: Some(id),
                kinds: vec![kind],
                recursive: true,
                limit: KNOWN_BY,
                ..ItemQuery::default()
            };
            Ok::<_, EngineError>(c.items_ex(&s, q, false)?.items)
        };
        let (name, songs, albums) = match who(c, &s, id)? {
            // The albums a guest is on are somebody else's.
            Who::Guest { name, songs } => (name, songs, Vec::new()),
            Who::Artist(real) => {
                let v = c.item(&s, real)?;
                let name = v.row.title.clone();
                if let Some(m) = mbid_of(&v, Provider::MusicBrainzArtist) {
                    return Ok((Some(m), name, Vec::new(), KnownBy::default()));
                }
                let albums = below(real, ItemKind::Album)?;
                (name, below(real, ItemKind::Track)?, albums)
            }
        };
        let recordings: Vec<String> = songs
            .iter()
            .filter_map(|v| mbid_of(v, Provider::MusicBrainzRecording))
            .take(RECORDINGS)
            .collect();
        let long = |v: &ItemView| v.row.runtime_ms.and_then(|l| u64::try_from(l).ok());
        let by = KnownBy {
            songs: songs
                .iter()
                .take(KNOWN_BY as usize)
                .map(|v| (v.row.title.clone(), long(v)))
                .collect(),
            albums: albums.iter().map(|v| v.row.title.clone()).collect(),
        };
        Ok((None, name, recordings, by))
    })
    .await?;
    let mut how = Answered {
        available: src.is_some(),
        ..Answered::default()
    };
    if let Some(mbid) = known {
        let mbid = Some(mbid.to_ascii_lowercase());
        return Ok(Json(Found { mbid, how }));
    }
    let Some(Extension(src)) = src else {
        return Ok(Json(Found { mbid: None, how }));
    };
    let key = engine_core::artist_key(&name);
    for r in recordings {
        let (song, one) = taken(src.song(&r).await)?;
        let mbid = song.and_then(|s| {
            s.artists
                .into_iter()
                .find(|p| engine_core::artist_key(&p.name) == key)?
                .mbid
        });
        if mbid.is_some() {
            return Ok(Json(Found { mbid, how: one }));
        }
        if one.away || one.retry_after_secs.is_some() {
            how = one;
            return Ok(Json(Found { mbid: None, how }));
        }
    }
    let (mbid, how) = taken(src.person(&name, by).await)?;
    Ok(Json(Found { mbid, how }))
}
