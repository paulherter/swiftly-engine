//! The filters of `GET /Items` (Jellyfin's `ItemsController`): which kinds a request means and the
//! finer conditions, read from the query string into the engine's own query.
//!
//! Answered but without an effect, because the engine does not hold what they ask about or the
//! answer would be the same: `VideoTypes` (every video is a file here), `AiredDuringSeason`,
//! `HasTrailer`, `HasSpecialFeature`, `ImageTypes`, `Containers`, `AudioCodecs`, `VideoCodecs`,
//! `MinDateLastSaved`, `AlbumArtistStartsWithOrGreater` and `GroupItems`.

use std::collections::HashSet;
use std::sync::Mutex;

use engine_domain::{
    Id, ItemKind, ItemQuery, Provider, Resolution, SeriesStatus, SortField, SortOrder,
};

use crate::ci::Q;
use crate::dto;

/// An id no item has: a query that asks for it finds nothing (an empty list means "no filter").
const NO_ID: [u8; 16] = [0; 16];

/// The query can match nothing.
pub(crate) fn nothing(iq: &mut ItemQuery) {
    iq.ids = vec![Id::from_bytes(NO_ID)];
}

/// Keeps only `kinds` of what the query asks for.
fn only(iq: &mut ItemQuery, keep: impl Fn(ItemKind) -> bool) {
    if iq.kinds.is_empty() {
        iq.kinds = ALL_KINDS.to_vec();
    }
    iq.kinds.retain(|k| keep(*k));
    if iq.kinds.is_empty() {
        nothing(iq);
    }
}

/// `tmdb.603`, as `AnyProviderIdEquals` writes it. `None` for a provider the engine does not know.
fn provider_id(text: &str) -> Option<(Provider, String)> {
    let (name, number) = text.trim().split_once('.')?;
    let provider = match name.to_ascii_lowercase().as_str() {
        "tmdb" => Provider::Tmdb,
        "imdb" => Provider::Imdb,
        "tvdb" => Provider::Tvdb,
        "musicbrainz" => Provider::MusicBrainz,
        "musicbrainzartist" => Provider::MusicBrainzArtist,
        "musicbrainzalbum" => Provider::MusicBrainzAlbum,
        "musicbrainzreleasegroup" => Provider::MusicBrainzReleaseGroup,
        "musicbrainzalbumartist" => Provider::MusicBrainzAlbumArtist,
        "musicbrainztrack" => Provider::MusicBrainzTrack,
        "musicbrainzrecording" => Provider::MusicBrainzRecording,
        _ => return None,
    };
    Some((provider, number.to_owned()))
}

/// Every kind a list shows (an extra belongs to its film).
const ALL_KINDS: [ItemKind; 14] = [
    ItemKind::Movie,
    ItemKind::Video,
    ItemKind::Series,
    ItemKind::Season,
    ItemKind::Episode,
    ItemKind::Collection,
    ItemKind::Artist,
    ItemKind::Album,
    ItemKind::Track,
    ItemKind::Photo,
    ItemKind::PhotoAlbum,
    ItemKind::Book,
    ItemKind::AudioBook,
    ItemKind::Folder,
];

/// Jellyfin's `MediaType` of a kind; folders have none.
fn media_type(k: ItemKind) -> &'static str {
    match k {
        ItemKind::Movie | ItemKind::Episode | ItemKind::Video => "video",
        ItemKind::Track | ItemKind::AudioBook => "audio",
        ItemKind::Photo => "photo",
        ItemKind::Book => "book",
        _ => "",
    }
}

fn number<T: std::str::FromStr>(q: &Q, key: &str) -> Option<T> {
    q.get(key).and_then(|v| v.trim().parse().ok())
}

/// A date with or without a time of day, as Unix ms.
fn date(q: &Q, key: &str) -> Option<i64> {
    let v = q.get(key)?.trim();
    crate::livetv::parse_iso(v).or_else(|| crate::livetv::parse_iso(&format!("{v}T00:00:00Z")))
}

fn text(q: &Q, key: &str) -> Option<String> {
    q.get(key)
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.chars().take(200).collect())
}

/// Reads every filter of the request into `iq`, which already has its kinds
/// (`IncludeItemTypes`), its parent and its ids.
pub(crate) fn read(iq: &mut ItemQuery, q: &Q) {
    // Types were named and none of them exists here: the answer is empty, not everything.
    if iq.kinds.is_empty() && !q.list("includeitemtypes").is_empty() {
        nothing(iq);
    }
    let excluded = dto::item_kinds(&q.list("excludeitemtypes"));
    if !excluded.is_empty() {
        only(iq, |k| !excluded.contains(&k));
    }
    let numbers = q.list("anyprovideridequals");
    if !numbers.is_empty() {
        iq.filter.provider_ids = numbers.iter().filter_map(|n| provider_id(n)).collect();
        if iq.filter.provider_ids.is_empty() {
            nothing(iq);
        }
    }
    let media = q.list("mediatypes");
    if !media.is_empty() {
        only(iq, |k| {
            media.iter().any(|m| m.eq_ignore_ascii_case(media_type(k)))
        });
    }
    if q.bool("ismovie") == Some(true) {
        only(iq, |k| k == ItemKind::Movie);
    }
    if q.bool("isseries") == Some(true) {
        only(iq, |k| k == ItemKind::Series);
    }
    let mut folder = q.bool("isfolder");
    for f in q.list("filters") {
        match f.to_ascii_lowercase().as_str() {
            "isplayed" => iq.is_played = Some(true),
            "isunplayed" => iq.is_played = Some(false),
            "isfavorite" => iq.is_favorite = Some(true),
            "isresumable" => iq.is_resumable = Some(true),
            "isfavoriteorlikes" | "likes" => iq.filter.is_liked = Some(true),
            "isfolder" => folder = Some(true),
            "isnotfolder" => folder = Some(false),
            _ => {}
        }
    }
    if let Some(folder) = folder {
        only(iq, |k| k.is_folder() == folder);
    }
    // What the engine never has: episodes without a file, 3D films, theme songs and theme videos.
    let virtual_only = |key: &str| {
        let l = q.list(key);
        !l.is_empty() && l.iter().all(|v| v.eq_ignore_ascii_case("virtual"))
    };
    if ["ismissing", "is3d", "hasthemesong", "hasthemevideo"]
        .iter()
        .any(|k| q.bool(k) == Some(true))
        || virtual_only("locationtypes")
    {
        nothing(iq);
    }
    let f = &mut iq.filter;
    f.exclude_ids = q
        .list("excludeitemids")
        .iter()
        .filter_map(|v| Id::from_hex(v).ok())
        .collect();
    f.name_starts_with = text(q, "namestartswith");
    f.name_from = text(q, "namestartswithorgreater");
    f.name_before = text(q, "namelessthan");
    f.parent_number = number(q, "parentindexnumber");
    f.number = number(q, "indexnumber");
    f.tags = q.pipe_list("tags");
    f.official_ratings = q.pipe_list("officialratings");
    f.has_official_rating = q.bool("hasofficialrating");
    f.min_community_rating = number(q, "mincommunityrating");
    f.min_critic_rating = number(q, "mincriticrating");
    f.premiere_from = date(q, "minpremieredate");
    f.premiere_to = date(q, "maxpremieredate");
    f.has_subtitles = q.bool("hassubtitles");
    let states = q.list("seriesstatus");
    f.series_status = states
        .iter()
        .filter_map(|s| SeriesStatus::parse(s))
        .collect();
    let no_such_state = !states.is_empty() && f.series_status.is_empty();
    let (hd, uhd) = (q.bool("ishd"), q.bool("is4k"));
    f.resolutions = [
        (Resolution::Sd, hd == Some(false)),
        (Resolution::Hd, hd == Some(true)),
        (Resolution::Uhd, uhd == Some(true)),
    ]
    .into_iter()
    .filter_map(|(r, on)| on.then_some(r))
    .collect();
    if no_such_state {
        nothing(iq);
    }
}

/// Whether the films and series of this list stand inside their collections (Jellyfin's
/// `Folder.CollapseBoxSetItems` and `AllowBoxSetCollapsing`): in a list of everything, or when the
/// app asks for it, and never once the list is about single titles. `IsFolder` is not read by
/// Jellyfin; here an app that names it gets no folder it did not ask for.
pub(crate) fn folds(iq: &ItemQuery, q: &Q) -> bool {
    let of_everything = q.list("includeitemtypes").is_empty();
    if !q.bool("collapseboxsetitems").unwrap_or(of_everything) {
        return false;
    }
    let grouped = |k: &ItemKind| matches!(k, ItemKind::Movie | ItemKind::Series | ItemKind::Video);
    if !(iq.kinds.is_empty() || iq.kinds.iter().any(grouped))
        || dto::item_kinds(&q.list("excludeitemtypes")).contains(&ItemKind::Collection)
    {
        return false;
    }
    const SINGLE: &[&str] = &[
        "adjacentto",
        "albumartistids",
        "albumids",
        "artistids",
        "contributingartistids",
        "filters",
        "genreids",
        "genres",
        "hasimdbid",
        "hasofficialrating",
        "hasoverview",
        "hasparentalrating",
        "hasspecialfeature",
        "hassubtitles",
        "hasthemesong",
        "hasthemevideo",
        "hastmdbid",
        "hastrailer",
        "ids",
        "imagetypes",
        "is3d",
        "is4k",
        "isfavorite",
        "isfolder",
        "ishd",
        "islocked",
        "isplaceholder",
        "isplayed",
        "officialratings",
        "person",
        "personids",
        "searchterm",
        "studioids",
        "studios",
        "tags",
        "videotypes",
        "years",
    ];
    let single_sort = |(f, _): &(SortField, SortOrder)| {
        matches!(
            f,
            SortField::CommunityRating | SortField::CriticRating | SortField::Runtime
        )
    };
    iq.ids.is_empty()
        && iq.filter.among.is_none()
        && !iq.sort.iter().any(single_sort)
        && !SINGLE
            .iter()
            .any(|k| q.get(k).is_some_and(|v| !v.trim().is_empty()))
}

/// `SortBy` with `SortOrder`.
pub(crate) fn sorts(q: &Q) -> Vec<(SortField, SortOrder)> {
    let orders = q.list("sortorder");
    let mut out = Vec::new();
    for (i, by) in q.list("sortby").iter().enumerate() {
        let desc = orders
            .get(i)
            .or(orders.first())
            .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
        let mut add = |f: SortField, flip: bool| {
            out.push((
                f,
                if desc != flip {
                    SortOrder::Descending
                } else {
                    SortOrder::Ascending
                },
            ));
        };
        match by.to_ascii_lowercase().as_str() {
            "sortname" | "name" => add(SortField::SortName, false),
            "datecreated" => add(SortField::DateCreated, false),
            "datelastcontentadded" => add(SortField::DateLastContentAdded, false),
            "premieredate" => add(SortField::PremiereDate, false),
            "productionyear" => add(SortField::Year, false),
            "communityrating" => add(SortField::CommunityRating, false),
            "criticrating" => add(SortField::CriticRating, false),
            "officialrating" => add(SortField::OfficialRating, false),
            "runtime" | "runtimeticks" => add(SortField::Runtime, false),
            "playcount" => add(SortField::PlayCount, false),
            "dateplayed" => add(SortField::DatePlayed, false),
            "datefavorited" => add(SortField::DateFavorited, false),
            "isfavoriteorliked" => add(SortField::Favorite, false),
            "isplayed" => add(SortField::Played, false),
            "isunplayed" => add(SortField::Played, true),
            "isfolder" => add(SortField::Folder, false),
            "seriessortname" => add(SortField::SeriesName, false),
            "album" => add(SortField::Album, false),
            "albumartist" | "artist" => add(SortField::Artist, false),
            "studio" => add(SortField::Studio, false),
            "indexnumber" | "parentindexnumber" | "airedepisodeorder" => {
                add(SortField::TrackNumber, false);
            }
            // The handler puts the seed of this list in.
            "random" => add(SortField::Shuffle(0), false),
            _ => {}
        }
    }
    out
}

/// What a random list is remembered by: everything the request asks for except which page.
pub(crate) fn list_name(q: &Q) -> String {
    let mut parts: Vec<String> = q
        .pairs()
        .filter(|(k, _)| {
            !["startindex", "limit", "api_key", "apikey"]
                .iter()
                .any(|p| k.eq_ignore_ascii_case(p))
        })
        .map(|(k, v)| format!("{}={v}", k.to_ascii_lowercase()))
        .collect();
    parts.sort();
    parts.join("&")
}

/// Parameters of `/Items` the engine reads, plus those that only shape the answer.
const READ: &[&str] = &[
    "adjacentto",
    "albumartistids",
    "albumids",
    "anyprovideridequals",
    "api_key",
    "apikey",
    "artistids",
    "collapseboxsetitems",
    "contributingartistids",
    "enableimages",
    "enableimagetypes",
    "enabletotalrecordcount",
    "enableuserdata",
    "excludeitemids",
    "excludeitemtypes",
    "excludelocationtypes",
    "fields",
    "filters",
    "genreids",
    "genres",
    "groupitems",
    "hasofficialrating",
    "hassubtitles",
    "hasthemesong",
    "hasthemevideo",
    "ids",
    "imagetypelimit",
    "includeitemtypes",
    "indexnumber",
    "is3d",
    "is4k",
    "isfavorite",
    "isfolder",
    "ishd",
    "ismissing",
    "ismovie",
    "isplayed",
    "isseries",
    "limit",
    "locationtypes",
    "maxpremieredate",
    "mediatypes",
    "mincommunityrating",
    "mincriticrating",
    "minpremieredate",
    "namelessthan",
    "namestartswith",
    "namestartswithorgreater",
    "officialratings",
    "parentid",
    "parentindexnumber",
    "personids",
    "recursive",
    "searchterm",
    "seriesstatus",
    "sortby",
    "sortorder",
    "startindex",
    "studioids",
    "studios",
    "tags",
    "userid",
    "years",
];

/// Writes each filter the engine does not apply into the log, once per app, so a gap an app runs
/// into can be found. Names only, never a value.
pub(crate) fn note_unread(q: &Q, app: &str) {
    static NOTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    for (k, _) in q.pairs() {
        let name: String = k.to_ascii_lowercase().chars().take(40).collect();
        if READ.contains(&name.as_str()) {
            continue;
        }
        let mut noted = NOTED.lock().unwrap_or_else(|p| p.into_inner());
        let noted = noted.get_or_insert_default();
        if noted.len() < 1000 && noted.insert(format!("{app} {name}")) {
            tracing::debug!(app, filter = %name, "/Items parameter without an effect");
        }
    }
}
