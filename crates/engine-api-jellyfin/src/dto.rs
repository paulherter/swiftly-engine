//! Mapping from engine-core views to the Jellyfin wire DTOs (`swiftly-proto`).

use std::collections::BTreeMap;

use engine_core::{ItemView, SourceView};
use engine_domain::{ItemKind, Library, LibraryKind, Policy, StreamKind, StreamRow, User};
use swiftly_proto::auth::{UserDto, UserPolicy};
use swiftly_proto::item::{BaseItemDto, UserItemDataDto};
use swiftly_proto::media::{MediaSourceInfo, MediaStream};
use swiftly_proto::time::format_unix_ms;
use swiftly_proto::{
    BaseItemKind, CollectionType, Id, LocationType, MediaProtocol, MediaSourceType,
    MediaStreamType, MediaType, SubtitleDeliveryMethod, Ticks, VideoRangeType,
};

/// Which heavy parts the client asked for with `Fields=`.
#[derive(Debug, Clone, Default)]
pub struct Fields {
    pub media_sources: bool,
    pub media_streams: bool,
    pub chapters: bool,
    /// `Trickplay`: the preview sheets of each source (`Fields=Trickplay`).
    pub trickplay: bool,
    /// `RemoteTrailers`: trailers on the net.
    pub remote_trailers: bool,
    /// Server paths (`Path`): only for administrators and API keys, never for other users.
    pub path: bool,
    /// The caller's download right (`EnableContentDownloading`): `CanDownload` of a file item
    /// follows it, the same rule `/Items/{id}/Download` checks (JF-2).
    pub download: bool,
}

impl Fields {
    /// The fields of an item detail call: everything, and the path for administrators
    /// (`admin` is the session's: a PIN sign-in of an admin is no admin).
    pub fn detail(policy: &Policy, admin: bool) -> Fields {
        Fields {
            path: admin,
            download: policy.enable_content_downloading,
            ..Fields::default()
        }
    }

    /// `policy` is the caller's: a non-admin asking for `Path` gets none, and so does a PIN
    /// sign-in of an admin (`admin` is the session's).
    pub fn parse(list: &[String], policy: &Policy, admin: bool) -> Fields {
        let has = |n: &str| list.iter().any(|f| f.eq_ignore_ascii_case(n));
        Fields {
            path: admin && has("Path"),
            media_sources: has("MediaSources"),
            media_streams: has("MediaStreams"),
            chapters: has("Chapters"),
            trickplay: has("Trickplay"),
            remote_trailers: has("RemoteTrailers"),
            download: policy.enable_content_downloading,
        }
    }
}

fn kind_of(k: ItemKind) -> BaseItemKind {
    match k {
        ItemKind::Movie => BaseItemKind::Movie,
        ItemKind::Video => BaseItemKind::Video,
        ItemKind::Series => BaseItemKind::Series,
        ItemKind::Season => BaseItemKind::Season,
        ItemKind::Episode => BaseItemKind::Episode,
        ItemKind::Collection => BaseItemKind::BoxSet,
        ItemKind::Artist => BaseItemKind::MusicArtist,
        ItemKind::Album => BaseItemKind::MusicAlbum,
        ItemKind::Track => BaseItemKind::Audio,
        ItemKind::Extra => BaseItemKind::Video,
        ItemKind::Photo => BaseItemKind::Photo,
        ItemKind::PhotoAlbum => BaseItemKind::PhotoAlbum,
        ItemKind::Book => BaseItemKind::Book,
        ItemKind::AudioBook => BaseItemKind::AudioBook,
        ItemKind::Folder => BaseItemKind::Folder,
        _ => BaseItemKind::Folder,
    }
}

/// `ItemKind` from a Jellyfin `IncludeItemTypes` value.
pub fn item_kinds(wire: &[String]) -> Vec<ItemKind> {
    let mut out = Vec::new();
    for w in wire {
        let k = match w.to_ascii_lowercase().as_str() {
            "movie" => vec![ItemKind::Movie],
            "video" => vec![ItemKind::Video],
            "series" => vec![ItemKind::Series],
            "season" => vec![ItemKind::Season],
            "episode" => vec![ItemKind::Episode],
            "boxset" => vec![ItemKind::Collection],
            "musicartist" => vec![ItemKind::Artist],
            "musicalbum" => vec![ItemKind::Album],
            "audio" => vec![ItemKind::Track],
            "photo" => vec![ItemKind::Photo],
            "photoalbum" => vec![ItemKind::PhotoAlbum],
            "book" => vec![ItemKind::Book],
            "audiobook" => vec![ItemKind::AudioBook],
            "folder" => vec![ItemKind::Folder],
            _ => vec![],
        };
        out.extend(k);
    }
    out
}

/// Image kinds the store may use for a Jellyfin image type.
pub fn image_aliases(wire: &str) -> &'static [&'static str] {
    match wire.to_ascii_lowercase().as_str() {
        "primary" => &["primary", "poster"],
        "backdrop" => &["backdrop", "fanart"],
        "logo" => &["logo", "clearlogo"],
        "thumb" => &["thumb"],
        "banner" => &["banner"],
        "art" => &["art", "clearart"],
        "disc" => &["disc"],
        "chapter" => &["chapter"],
        _ => &[],
    }
}

fn wire_image(kind: &str) -> Option<&'static str> {
    match kind.to_ascii_lowercase().as_str() {
        "primary" | "poster" => Some("Primary"),
        "backdrop" | "fanart" => Some("Backdrop"),
        "logo" | "clearlogo" => Some("Logo"),
        "thumb" => Some("Thumb"),
        "banner" => Some("Banner"),
        "art" | "clearart" => Some("Art"),
        "disc" => Some("Disc"),
        _ => None,
    }
}

fn new_dto(id: Id, name: &str, kind: BaseItemKind) -> Option<BaseItemDto> {
    serde_json::from_value(serde_json::json!({"Id": id, "Name": name, "Type": kind})).ok()
}

pub(crate) fn ticks(ms: i64) -> Ticks {
    Ticks::from_ms(ms)
}

/// `None` for a mixed library: like Jellyfin, clients then show it as a plain folder view.
fn collection_type(k: LibraryKind) -> Option<CollectionType> {
    match k {
        LibraryKind::Movies => Some(CollectionType::Movies),
        LibraryKind::Shows => Some(CollectionType::TvShows),
        LibraryKind::Music => Some(CollectionType::Music),
        LibraryKind::Mixed => None,
        LibraryKind::Books => Some(CollectionType::Books),
        LibraryKind::Videos | LibraryKind::Photos => Some(CollectionType::HomeVideos),
        _ => Some(CollectionType::HomeVideos),
    }
}

/// A library as a Jellyfin "view" (`CollectionFolder`).
pub fn view_dto(server: Id, lib: &Library) -> Option<BaseItemDto> {
    let mut d = new_dto(lib.id, &lib.name, BaseItemKind::CollectionFolder)?;
    d.server_id = Some(server);
    d.is_folder = Some(true);
    d.collection_type = collection_type(lib.kind);
    d.location_type = Some(LocationType::FileSystem);
    d.sort_name = Some(lib.name.to_lowercase());
    d.date_created = Some(format_unix_ms(lib.created_at));
    d.etag = Some(format!("{:x}", lib.rev));
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    d.can_delete = Some(false);
    d.can_download = Some(false);
    Some(d)
}

/// The fixed id of the root folder above all views.
pub fn root_id() -> Id {
    name_id("view", "root")
}

/// Jellyfin's root folder: the parent of every view.
pub fn root_dto(server: Id) -> Option<BaseItemDto> {
    let mut d = new_dto(root_id(), "Media Folders", BaseItemKind::UserRootFolder)?;
    d.server_id = Some(server);
    d.is_folder = Some(true);
    d.sort_name = Some("media folders".into());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    d.can_delete = Some(false);
    d.can_download = Some(false);
    Some(d)
}

/// The fixed id of the "Collections" view.
pub fn collections_view_id() -> Id {
    name_id("view", "collections")
}

/// The "Collections" view clients list next to the libraries once there is a box set.
pub fn collections_view_dto(server: Id) -> Option<BaseItemDto> {
    made_up_view(
        server,
        collections_view_id(),
        "Collections",
        CollectionType::BoxSets,
    )
}

/// The fixed id of the "Playlists" view (the same for every user and server).
pub fn playlists_view_id() -> Id {
    name_id("view", "playlists")
}

/// The "Playlists" view clients list next to the libraries once a person has a playlist.
pub fn playlists_view_dto(server: Id) -> Option<BaseItemDto> {
    made_up_view(
        server,
        playlists_view_id(),
        "Playlists",
        CollectionType::Playlists,
    )
}

/// A view that is no library of its own.
fn made_up_view(server: Id, id: Id, name: &str, kind: CollectionType) -> Option<BaseItemDto> {
    let mut d = new_dto(id, name, BaseItemKind::CollectionFolder)?;
    d.server_id = Some(server);
    d.is_folder = Some(true);
    d.collection_type = Some(kind);
    d.sort_name = Some(name.to_lowercase());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    d.can_delete = Some(false);
    d.can_download = Some(false);
    Some(d)
}

pub fn live_tv_view_id() -> Id {
    name_id("view", "livetv")
}

/// The "Live TV" view (Jellyfin `GetInternalLiveTvFolder`: a `UserView` with a fixed id).
pub fn live_tv_view_dto(server: Id) -> Option<BaseItemDto> {
    let mut d = new_dto(live_tv_view_id(), "Live TV", BaseItemKind::UserView)?;
    d.server_id = Some(server);
    d.is_folder = Some(true);
    d.collection_type = Some(CollectionType::LiveTv);
    d.sort_name = Some("live tv".into());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    d.can_delete = Some(false);
    d.can_download = Some(false);
    Some(d)
}

/// A playlist as a Jellyfin `Playlist` item.
pub fn playlist_dto(server: Id, p: &engine_domain::Playlist) -> Option<BaseItemDto> {
    let mut d = new_dto(p.id, &p.name, BaseItemKind::Playlist)?;
    d.server_id = Some(server);
    d.is_folder = Some(true);
    d.media_type = Some(match p.media {
        engine_domain::PlaylistMedia::Audio => swiftly_proto::MediaType::Audio,
        engine_domain::PlaylistMedia::Video => swiftly_proto::MediaType::Video,
    });
    d.child_count = i32::try_from(p.entry_count).ok();
    d.sort_name = Some(p.name.to_lowercase());
    d.date_created = Some(format_unix_ms(p.created_at));
    d.etag = Some(format!("{:x}", p.updated_at));
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    // A list read from a file of the library has no owner and cannot be changed.
    d.can_delete = Some(p.owner != Id::from_bytes([0; 16]));
    d.can_download = Some(false);
    d.location_type = Some(LocationType::Virtual);
    Some(d)
}

/// Jellyfin's `BaseItem.CanDownload()`: a video, audio or book file is downloadable, a folder
/// (series, season, album, collection, …) never. The user's right comes on top (`Fields::download`).
fn downloadable(k: ItemKind) -> bool {
    matches!(
        k,
        ItemKind::Movie
            | ItemKind::Video
            | ItemKind::Episode
            | ItemKind::Extra
            | ItemKind::Track
            | ItemKind::Book
            | ItemKind::AudioBook
    )
}

/// A stable id for a genre or studio name (clients want an id for each).
fn name_id(scope: &str, name: &str) -> Id {
    let h = blake3::hash(format!("{scope}:{}", name.to_lowercase()).as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.as_bytes()[..16]);
    Id::from_bytes(b)
}

/// The id of a performing artist (a name from track tags, no item of its own).
pub fn performing_artist_id(name: &str) -> Id {
    name_id("artist", &engine_core::artist_id_key(name))
}

/// A performing artist as a `MusicArtist` item: a person named on tracks, never an album artist.
pub fn performing_artist_dto(server: Id, name: &str) -> Option<BaseItemDto> {
    let mut d = new_dto(performing_artist_id(name), name, BaseItemKind::MusicArtist)?;
    d.server_id = Some(server);
    d.sort_name = Some(name.to_lowercase());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    Some(d)
}

/// A genre as a Jellyfin `Genre` item: name, stable id, no images.
/// A genre of music items (`MusicGenre`).
pub fn music_genre_dto(server: Id, name: &str) -> Option<BaseItemDto> {
    let mut d = genre_dto(server, name)?;
    d.kind = BaseItemKind::MusicGenre;
    Some(d)
}

/// The id [`genre_dto`] gives a genre name.
pub fn genre_id(name: &str) -> Id {
    name_id("genre", name)
}

pub fn genre_dto(server: Id, name: &str) -> Option<BaseItemDto> {
    let mut d = new_dto(name_id("genre", name), name, BaseItemKind::Genre)?;
    d.server_id = Some(server);
    d.sort_name = Some(name.to_lowercase());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    Some(d)
}

/// A studio as a Jellyfin `Studio` item (stable id from the name).
pub fn studio_dto(server: Id, name: &str) -> Option<BaseItemDto> {
    let mut d = new_dto(name_id("studio", name), name, BaseItemKind::Studio)?;
    d.server_id = Some(server);
    d.sort_name = Some(name.to_lowercase());
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    Some(d)
}

/// The stable id [`studio_dto`] gives a studio name (for `StudioIds` filters).
pub fn studio_id(name: &str) -> Id {
    name_id("studio", name)
}

/// A production year as a Jellyfin `Year` item.
pub fn year_dto(server: Id, year: i32) -> Option<BaseItemDto> {
    let name = year.to_string();
    let mut d = new_dto(name_id("year", &name), &name, BaseItemKind::Year)?;
    d.server_id = Some(server);
    d.production_year = Some(year);
    d.sort_name = Some(name);
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    Some(d)
}

/// A person as a Jellyfin `Person` item.
pub fn person_dto(server: Id, p: &engine_domain::PersonRow) -> Option<BaseItemDto> {
    let mut d = new_dto(p.id, &p.name, BaseItemKind::Person)?;
    d.server_id = Some(server);
    d.sort_name = Some(p.name.to_lowercase());
    d.overview = p.overview.clone();
    d.premiere_date = p.birth_date.map(format_unix_ms);
    d.image_tags = Some(BTreeMap::new());
    d.backdrop_image_tags = Some(Vec::new());
    Some(d)
}

/// Chapter marks as Jellyfin `Chapters`.
pub fn chapters_dto(chapters: &[(i64, Option<String>)]) -> Vec<swiftly_proto::media::ChapterInfo> {
    chapters
        .iter()
        .map(|(ms, name)| swiftly_proto::media::ChapterInfo {
            start_position_ticks: ticks(*ms),
            name: name.clone(),
            image_tag: None,
            image_date_modified: swiftly_proto::media::default_image_date(),
        })
        .collect()
}

fn person_kind(k: &str) -> &'static str {
    match k {
        "director" => "Director",
        "writer" => "Writer",
        "producer" => "Producer",
        "guest" => "GuestStar",
        _ => "Actor",
    }
}

pub fn item_dto(server: Id, v: &ItemView, fields: &Fields, detail: bool) -> Option<BaseItemDto> {
    let r = &v.row;
    let mut d = new_dto(r.id, &r.title, kind_of(r.kind))?;
    if r.kind == ItemKind::Extra {
        // A local trailer is a `Trailer`, every other extra a `Video` with its `ExtraType`.
        let t = engine_domain::extra_type_of(&r.logical_key);
        if t == Some(engine_domain::ExtraType::Trailer) {
            d.kind = BaseItemKind::Trailer;
        }
        d.extra_type = t.map(|t| t.jellyfin_name().to_owned());
    }
    d.server_id = Some(server);
    d.etag = Some(format!("{:x}", r.rev));
    d.date_created = Some(format_unix_ms(r.added_at));
    d.sort_name = Some(r.sort_title.clone());
    d.original_title = r.original_title.clone();
    d.premiere_date = r.premiere_at.map(format_unix_ms);
    d.official_rating = r.official_rating.clone();
    d.overview = r.overview.clone();
    d.status = v.series_status.map(|s| s.as_str().to_owned());
    d.taglines = Some(r.tagline.iter().cloned().collect());
    d.genres = Some(v.genres.clone());
    d.studios = Some(
        v.studios
            .iter()
            .map(|n| swiftly_proto::item::NameGuidPair {
                name: n.clone(),
                id: name_id("studio", n),
            })
            .collect(),
    );
    d.people = Some(
        v.people
            .iter()
            .map(|p| swiftly_proto::item::BaseItemPerson {
                id: p.person_id,
                name: p.name.clone(),
                role: p.role.clone(),
                kind: person_kind(&p.kind).to_owned(),
                primary_image_tag: v.person_tags.get(&p.person_id).cloned(),
            })
            .collect(),
    );
    d.community_rating = r.community_rating;
    d.critic_rating = r.critic_rating.map(f64::from);
    d.production_year = r.year;
    d.run_time_ticks = r.runtime_ms.map(ticks);
    let folder = matches!(
        r.kind,
        ItemKind::Series
            | ItemKind::Season
            | ItemKind::Collection
            | ItemKind::Artist
            | ItemKind::Album
            | ItemKind::PhotoAlbum
            | ItemKind::Folder
    );
    d.is_folder = Some(folder);
    d.parent_id = Some(r.parent_id.unwrap_or(r.library_id));
    d.location_type = Some(LocationType::FileSystem);
    d.can_delete = Some(false);
    d.can_download = Some(fields.download && downloadable(r.kind));
    d.local_trailer_count = Some(v.counts.map_or(0, |c| c.trailers as i32));
    // Local trailers are items of their own (`LocalTrailerCount`); apps play those first.
    if detail || fields.remote_trailers {
        d.remote_trailers = Some(
            v.trailers
                .iter()
                .map(|t| swiftly_proto::item::MediaUrl {
                    url: Some(t.url()),
                    name: Some(t.name.clone()).filter(|n| !n.is_empty()),
                })
                .collect(),
        );
    }
    d.special_feature_count = Some(v.counts.map_or(0, |c| c.features as i32));
    d.provider_ids = Some(
        r.provider_ids
            .iter()
            .map(|(p, id)| {
                let name = match p {
                    engine_domain::Provider::Tmdb => "Tmdb",
                    engine_domain::Provider::Imdb => "Imdb",
                    engine_domain::Provider::Tvdb => "Tvdb",
                    engine_domain::Provider::MusicBrainz => "MusicBrainz",
                    engine_domain::Provider::MusicBrainzArtist => "MusicBrainzArtist",
                    engine_domain::Provider::MusicBrainzAlbum => "MusicBrainzAlbum",
                    engine_domain::Provider::MusicBrainzReleaseGroup => "MusicBrainzReleaseGroup",
                    engine_domain::Provider::MusicBrainzAlbumArtist => "MusicBrainzAlbumArtist",
                    engine_domain::Provider::MusicBrainzTrack => "MusicBrainzTrack",
                    engine_domain::Provider::MusicBrainzRecording => "MusicBrainzRecording",
                };
                (name.to_owned(), id.clone())
            })
            .collect(),
    );
    if let Some(c) = v.counts {
        d.child_count = Some(c.children as i32);
        d.recursive_item_count = Some(c.recursive as i32);
    }
    if let Some(n) = r.numbers {
        match r.kind {
            ItemKind::Episode => {
                d.index_number = n.episode.map(|x| x as i32);
                d.index_number_end = n.end_episode.map(|x| x as i32);
                d.parent_index_number = n.season.map(|x| x as i32);
                d.airs_before_season_number = n.airs_before_season.map(|x| x as i32);
                d.airs_before_episode_number = n.airs_before_episode.map(|x| x as i32);
                d.airs_after_season_number = n.airs_after_season.map(|x| x as i32);
            }
            ItemKind::Season => d.index_number = n.season.map(|x| x as i32),
            // Tracks keep the disc in `season` and the track number in `episode`.
            ItemKind::Track => {
                d.index_number = n.episode.filter(|x| *x > 0).map(|x| x as i32);
                d.parent_index_number = n.season.filter(|x| *x > 0).map(|x| x as i32);
            }
            _ => {}
        }
    }
    if let Some(m) = &v.music {
        let pair = |(id, name): &(Id, String)| swiftly_proto::item::NameGuidPair {
            name: name.clone(),
            id: *id,
        };
        if let Some(ar) = &m.artist {
            d.album_artist = Some(ar.1.clone());
            d.album_artists = Some(vec![pair(ar)]);
            d.artists = Some(vec![ar.1.clone()]);
            d.artist_items = Some(vec![pair(ar)]);
        }
        // The track's own artist tag (a compilation, a guest): `Artists` names the people in it
        // ("A feat. B" is two) and `ArtistItems` lists them under their performing-artist id
        // (`/Artists/{id}` answers it; one who is also an album artist answers with that page).
        // The album artist of this album keeps their real id.
        if let Some(t) = &m.track_artist {
            let names = engine_core::split_artist_names(t);
            let names = if names.is_empty() {
                vec![t.clone()]
            } else {
                names
            };
            let items = names
                .iter()
                .map(|n| swiftly_proto::item::NameGuidPair {
                    name: n.clone(),
                    id: match &m.artist {
                        Some((id, an))
                            if engine_core::artist_key(an) == engine_core::artist_key(n) =>
                        {
                            *id
                        }
                        _ => performing_artist_id(n),
                    },
                })
                .collect();
            d.artists = Some(names);
            d.artist_items = Some(items);
        }
        // Jellyfin sets `HasLyrics` on every Audio DTO, with no field filter.
        if r.kind == ItemKind::Track {
            d.has_lyrics = Some(m.has_lyrics);
        }
        // ReplayGain (dB to -18 LUFS): a track its own gain, an album the album gain.
        match r.kind {
            ItemKind::Track => d.normalization_gain = m.gain.and_then(|g| g.track_db),
            ItemKind::Album => d.normalization_gain = m.gain.and_then(|g| g.album_db),
            _ => {}
        }
        if let Some((id, name)) = &m.album {
            d.album = Some(name.clone());
            d.album_id = Some(*id);
            d.album_primary_image_tag = m.album_image_tag.clone();
        }
    }
    if let Some((id, name)) = &v.series {
        d.series_id = Some(*id);
        d.series_name = Some(name.clone());
    }
    if let Some((id, name, no)) = &v.season {
        d.season_id = Some(*id);
        d.season_name = Some(name.clone());
        if d.parent_index_number.is_none() {
            d.parent_index_number = no.map(|x| x as i32);
        }
    }
    let playable = matches!(
        r.kind,
        ItemKind::Movie
            | ItemKind::Episode
            | ItemKind::Video
            | ItemKind::Track
            | ItemKind::Extra
            | ItemKind::AudioBook
    );
    crate::books::apply(&mut d, v);
    if playable {
        d.media_type = Some(if matches!(r.kind, ItemKind::Track | ItemKind::AudioBook) {
            MediaType::Audio
        } else {
            MediaType::Video
        });
    }
    if r.kind == ItemKind::Photo {
        d.media_type = Some(MediaType::Photo);
        if let Some(x) = &v.photo {
            // Rotated pictures (EXIF 5..=8) show their sides swapped, as Jellyfin does.
            let swap = x.orientation.is_some_and(|o| o >= 5);
            let (w, h) = if swap {
                (x.height, x.width)
            } else {
                (x.width, x.height)
            };
            d.width = w.and_then(|v| i32::try_from(v).ok());
            d.height = h.and_then(|v| i32::try_from(v).ok());
            if let (Some(w), Some(h)) = (w, h)
                && h > 0
            {
                d.primary_image_aspect_ratio = Some(f64::from(w) / f64::from(h));
            }
            d.camera_make = x.make.clone();
            d.camera_model = x.model.clone();
            d.software = x.software.clone();
            d.exposure_time = x.exposure_time;
            d.focal_length = x.focal_length;
            d.aperture = x.aperture;
            d.iso_speed_rating = x.iso.and_then(|v| i32::try_from(v).ok());
            d.latitude = x.latitude;
            d.longitude = x.longitude;
            d.altitude = x.altitude;
            if let Some(ms) = x.taken_ms {
                d.date_created = Some(format_unix_ms(ms));
            }
        }
    }
    // Images: a tag only when an image row exists (never an ImageTags.Primary for nothing).
    let mut tags = BTreeMap::new();
    let mut backdrops = Vec::new();
    let mut blur: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for img in &v.images {
        match wire_image(&img.kind) {
            Some("Backdrop") => backdrops.push(img.tag.clone()),
            Some(w) => {
                tags.entry(w.to_owned()).or_insert_with(|| img.tag.clone());
                if let Some(h) = &img.blurhash {
                    blur.entry(w.to_owned())
                        .or_default()
                        .insert(img.tag.clone(), h.clone());
                }
                if w == "Primary"
                    && let (Some(wd), Some(ht)) = (img.width, img.height)
                    && ht > 0
                {
                    d.primary_image_aspect_ratio = Some(f64::from(wd) / f64::from(ht));
                }
            }
            None => {}
        }
    }
    // The series' art, the way Jellyfin clients expect it on episodes and seasons.
    if let Some((sid, _)) = &v.series {
        let pick = |kinds: &[&str]| {
            v.series_images
                .iter()
                .find(|i| kinds.contains(&i.kind.as_str()))
        };
        d.series_primary_image_tag = pick(&["primary", "poster"]).map(|i| i.tag.clone());
        // Jellyfin: the parent's picture is named only where the item has no Primary of its own.
        if !tags.contains_key("Primary")
            && let Some(p) = pick(&["primary", "poster"])
        {
            d.parent_primary_image_item_id = Some(*sid);
            d.parent_primary_image_tag = Some(p.tag.clone());
        }
        let back: Vec<String> = v
            .series_images
            .iter()
            .filter(|i| matches!(i.kind.as_str(), "backdrop" | "fanart"))
            .map(|i| i.tag.clone())
            .collect();
        if !back.is_empty() {
            d.parent_backdrop_item_id = Some(*sid);
            d.parent_backdrop_image_tags = Some(back);
        }
        if let Some(t) = pick(&["thumb"]) {
            d.parent_thumb_item_id = Some(*sid);
            d.parent_thumb_image_tag = Some(t.tag.clone());
        }
        if let Some(l) = pick(&["logo", "clearlogo"]) {
            d.parent_logo_item_id = Some(*sid);
            d.parent_logo_image_tag = Some(l.tag.clone());
        }
    }
    d.image_tags = Some(tags);
    d.backdrop_image_tags = Some(backdrops);
    if !blur.is_empty() {
        d.image_blur_hashes = Some(blur);
    }
    d.user_data = Some(user_data(v));
    if let Some(p) = v
        .sources
        .first()
        .and_then(|s| s.path.as_ref())
        .filter(|_| fields.path)
    {
        d.path = Some(p.display().to_string());
    }
    // A film in parts: the sources are the parts in play order (never versions), the runtime is
    // the sum (the core sums it), `PartCount` tells the client that `AdditionalParts` has more.
    if v.parts.len() >= 2 {
        d.part_count = i32::try_from(v.parts.len()).ok();
    }
    if detail || fields.media_sources || fields.media_streams {
        let mut sources: Vec<MediaSourceInfo> = v
            .sources
            .iter()
            .filter_map(|s| source_dto(s, fields.path))
            .collect();
        first_source_is_item(&mut sources, v.row.id);
        if let Some(first) = sources.first() {
            d.container = first.container.clone();
            if let Some(vs) = first
                .media_streams
                .iter()
                .find(|s| s.kind == MediaStreamType::Video)
            {
                d.width = vs.width;
                d.height = vs.height;
            }
        }
        if detail || fields.media_streams {
            d.media_streams = Some(
                sources
                    .first()
                    .map(|s| s.media_streams.clone())
                    .unwrap_or_default(),
            );
        }
        if detail || fields.media_sources {
            // Clients play the first source: the one the place belongs to (its own id stays).
            if let Some(i) = place_source(v) {
                let id = v.sources[i].file.id;
                if let Some(at) = sources.iter().position(|s| s.id == id) {
                    sources[..=at].rotate_right(1);
                }
            }
            d.media_sources = Some(sources);
        }
    }
    Some(d)
}

/// Which source the stored place was reached in, when that version is longer or shorter than the
/// title and not the first one.
fn place_source(v: &ItemView) -> Option<usize> {
    let d = v.data.as_ref().filter(|d| d.position_ms > 0)?;
    let file = d.position_file?;
    v.sources
        .iter()
        .position(|s| s.file.id == file)
        .filter(|i| *i > 0)
}

pub fn user_data(v: &ItemView) -> UserItemDataDto {
    let r = &v.row;
    let d = v.data.as_ref();
    let pos = d.map_or(0, |d| d.position_ms);
    // A film in parts: how far the person is counts over all parts, the position only inside the
    // file this item starts with (a player seeks there). The place in a later part is that part's.
    let first = v.parts.first();
    let (whole, start) = match (first, v.parts.last()) {
        (Some(a), Some(z)) => (
            Some(z.offset_ms + z.duration_ms).filter(|w| *w > 0),
            a.offset_ms,
        ),
        _ => (r.runtime_ms, 0),
    };
    let whole = place_source(v)
        .and_then(|i| v.sources[i].info.as_ref()?.duration_ms)
        .filter(|ms| *ms > 0)
        .or(whole)
        .or(r.runtime_ms);
    let inside = match first {
        Some(p) if v.parts.len() >= 2 && p.duration_ms > 0 => {
            pos.min((p.duration_ms - 1_000).max(0))
        }
        _ => pos,
    };
    UserItemDataDto {
        playback_position_ticks: ticks(inside),
        play_count: d.map_or(0, |d| d.play_count as i32),
        is_favorite: d.is_some_and(|d| d.is_favorite),
        played: d.is_some_and(|d| d.played) || v.all_played(),
        key: r.content_key.clone(),
        item_id: r.id,
        likes: d.and_then(|d| d.rating).map(|r| r >= 5.0),
        rating: d.and_then(|d| d.rating),
        played_percentage: match (whole, pos) {
            (Some(rt), p) if rt > 0 && p > 0 => {
                Some(((start + p) as f64 * 100.0 / rt as f64).min(100.0))
            }
            _ => None,
        },
        unplayed_item_count: v.unplayed.map(|n| i32::try_from(n).unwrap_or(i32::MAX)),
        last_played_date: d.and_then(|d| d.last_played_at).map(format_unix_ms),
    }
}

/// Jellyfin gives an item's first (default) media source the id of the item itself; clients such
/// as JellyCon use the source id as the path id of `/Videos/{id}/stream`. Other versions keep
/// their own ids. The file id of the first source still works as an input (`Core::media_path_id`).
pub fn first_source_is_item(sources: &mut [MediaSourceInfo], item: Id) {
    if let Some(first) = sources.first_mut() {
        first.id = item;
    }
}

/// `with_path`: put the server path into `Path` (administrators and API keys only).
pub fn source_dto(v: &SourceView, with_path: bool) -> Option<MediaSourceInfo> {
    let f = &v.file;
    let info = v.info.as_ref();
    let mut streams: Vec<MediaStream> = info
        .map(|i| i.streams.iter().filter_map(stream_dto).collect())
        .unwrap_or_default();
    // Subtitle files next to the video follow the probed streams.
    streams.extend(v.sidecar_rows().filter_map(|r| stream_dto(&r)));
    delivery(&mut streams, f);
    let default_audio = v.starting_audio(None);
    let default_sub = v.starting_subtitle(None, default_audio);
    let stem = f.name.rsplit_once('.').map_or(f.name.as_str(), |(a, _)| a);
    let container = info
        .map(|i| i.container.clone())
        .filter(|c| !c.is_empty())
        .or_else(|| f.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()));
    let mut json = serde_json::json!({
        "Protocol": MediaProtocol::File,
        "Id": f.id,
        "Type": MediaSourceType::Default,
        "Name": f.version_label.clone().unwrap_or_else(|| stem.to_owned()),
        "Size": f.size as i64,
        "SupportsDirectPlay": true,
        "SupportsDirectStream": true,
        "SupportsTranscoding": false,
        "SupportsProbing": true,
        "VideoType": "VideoFile",
        "MediaStreams": streams,
        "MediaAttachments": [],
        "Formats": [],
        "RequiredHttpHeaders": {},
    });
    if let Some(m) = json.as_object_mut() {
        if let Some(c) = container {
            m.insert("Container".into(), c.into());
        }
        if let Some(p) = v.path.as_ref().filter(|_| with_path) {
            m.insert("Path".into(), p.display().to_string().into());
        }
        if let Some(i) = info {
            if let Some(ms) = i.duration_ms {
                m.insert("RunTimeTicks".into(), ticks(ms).0.into());
            }
            if let Some(b) = i.bitrate {
                m.insert("Bitrate".into(), b.into());
            }
        }
        m.insert(
            "ETag".into(),
            format!("{:x}-{:x}", f.size, f.mtime_ns).into(),
        );
        if let Some(a) = default_audio {
            m.insert("DefaultAudioStreamIndex".into(), a.into());
        }
        if let Some(a) = default_sub {
            m.insert("DefaultSubtitleStreamIndex".into(), a.into());
        }
    }
    serde_json::from_value(json).ok()
}

fn stream_dto(s: &StreamRow) -> Option<MediaStream> {
    let kind = match s.kind? {
        StreamKind::Video => MediaStreamType::Video,
        StreamKind::Audio => MediaStreamType::Audio,
        StreamKind::Subtitle => MediaStreamType::Subtitle,
        StreamKind::Attachment => return None,
    };
    let codec = s.codec.clone();
    let text_sub = kind == MediaStreamType::Subtitle
        && codec.as_deref().is_some_and(|c| {
            matches!(
                c.to_ascii_lowercase().as_str(),
                "srt" | "subrip" | "ass" | "ssa" | "webvtt" | "mov_text" | "vtt"
            )
        });
    // The same classification the playback decision uses (the probe stores `DolbyVision`,
    // `HDR10Plus` ...; matching only lower-case `dovi` left Dolby Vision files without a range).
    let video_range_type = engine_core::conditions::range_type(
        s.video_range.as_deref(),
        s.dv_profile,
        s.dv_bl_compat_id,
        s.dv_el_present,
        s.hdr10plus,
    )
    .and_then(|n| serde_json::from_value::<VideoRangeType>(serde_json::Value::String(n)).ok());
    let display = display_title(s, kind);
    let json = serde_json::json!({
        "Index": s.idx,
        "Type": kind,
        "IsDefault": s.is_default,
        "IsForced": s.is_forced,
        "IsExternal": s.is_external,
        "IsHearingImpaired": s.is_hi,
        "IsTextSubtitleStream": text_sub,
        "SupportsExternalStream": false,
    });
    let mut m: MediaStream = serde_json::from_value(json).ok()?;
    m.codec = codec;
    m.language = s.language.clone();
    m.title = s.title.clone();
    m.display_title = Some(display);
    m.width = s.width.map(|x| x as i32);
    m.height = s.height.map(|x| x as i32);
    if kind == MediaStreamType::Video {
        // Display aspect ratio: the size times the sample aspect ratio (a DVD is 720 x 480
        // stored and 16:9 shown).
        m.aspect_ratio = s.display_aspect();
        m.is_interlaced = s.is_interlaced();
    }
    m.bit_rate = s.bit_rate;
    m.bit_depth = s.bit_depth.map(|x| x as i32);
    m.channels = s.channels.map(|x| x as i32);
    m.channel_layout = s.channel_layout.clone();
    m.sample_rate = s.sample_rate.map(|x| x as i32);
    m.profile = s.profile.clone();
    m.level = s.level.map(f64::from);
    m.average_frame_rate = s.frame_rate;
    m.real_frame_rate = s.frame_rate;
    m.color_space = s.color_space.clone();
    m.color_transfer = s.color_transfer.clone();
    m.color_primaries = s.color_primaries.clone();
    m.color_range = s.color_range.clone();
    m.video_range_type = video_range_type;
    m.dv_profile = s.dv_profile.map(|x| x as i32);
    m.dv_level = s.dv_level.map(|x| x as i32);
    m.dv_bl_signal_compatibility_id = s.dv_bl_compat_id.map(|x| x as i32);
    if kind == MediaStreamType::Subtitle {
        m.delivery_method = Some(SubtitleDeliveryMethod::Embed);
    }
    Some(m)
}

/// `DeliveryMethod` / `DeliveryUrl` of every subtitle (Jellyfin's `SubtitleDeliveryMethod`):
/// text goes out as a WebVTT file (`External`), bitmap subtitles stay inside the file (`Embed`),
/// codecs nobody can show are `Drop`. A transcode changes bitmap ones in `playback_info`.
fn delivery(streams: &mut [MediaStream], f: &engine_domain::FileRow) {
    for m in streams
        .iter_mut()
        .filter(|m| m.kind == MediaStreamType::Subtitle)
    {
        let codec = m.codec.clone().unwrap_or_default();
        if m.is_text_subtitle_stream {
            m.supports_external_stream = true;
            m.delivery_method = Some(SubtitleDeliveryMethod::External);
            m.delivery_url = f
                .item_id
                .map(|item| format!("/Videos/{item}/{}/Subtitles/{}/0/Stream.vtt", f.id, m.index));
        } else if engine_ffmpeg::subs::is_image_codec(&codec) {
            m.delivery_method = Some(SubtitleDeliveryMethod::Embed);
        } else {
            m.delivery_method = Some(SubtitleDeliveryMethod::Drop);
        }
    }
}

/// Spellings of one subtitle format (`subrip` is `srt`, `webvtt` is `vtt`, `ssa` is `ass`).
fn sub_format_class(f: &str) -> &str {
    match f {
        "subrip" | "srt" => "srt",
        "webvtt" | "vtt" => "vtt",
        "ssa" | "ass" => "ass",
        o => o,
    }
}

/// Jellyfin's `StreamBuilder.GetSubtitleProfile` for direct play: a text subtitle that sits INSIDE
/// the file is `Embed` when the client's `DeviceProfile.SubtitleProfiles` lists its format with
/// `Method: Embed` (the client reads it from the container itself, no `Stream.vtt` is fetched,
/// nothing is extracted); `External` stays only when the client lists it as `External` first or
/// not at all. First matching entry wins. No `SubtitleProfiles` in the profile: unchanged.
pub fn apply_subtitle_profile(streams: &mut [MediaStream], profile: &serde_json::Value) {
    let Some(list) = profile
        .as_object()
        .and_then(|o| {
            o.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("SubtitleProfiles"))
        })
        .and_then(|(_, v)| v.as_array())
    else {
        return;
    };
    let entries: Vec<(String, String)> = list
        .iter()
        .filter_map(|e| {
            let get = |n: &str| {
                e.as_object()?
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(n))
                    .and_then(|(_, v)| v.as_str())
                    .map(str::to_ascii_lowercase)
            };
            Some((get("Format")?, get("Method")?))
        })
        .collect();
    for m in streams.iter_mut().filter(|m| {
        m.kind == MediaStreamType::Subtitle
            && !m.is_external
            && m.delivery_method == Some(SubtitleDeliveryMethod::External)
    }) {
        let codec = m.codec.clone().unwrap_or_default().to_ascii_lowercase();
        let class = sub_format_class(&codec);
        let first = entries
            .iter()
            .find(|(f, method)| {
                sub_format_class(f) == class && (method == "embed" || method == "external")
            })
            .map(|(_, method)| method.as_str());
        if first == Some("embed") {
            m.delivery_method = Some(SubtitleDeliveryMethod::Embed);
            m.delivery_url = None;
        }
    }
    // A client that only loads subtitle files and names `srt` (Findroid: srt + ass, External, no Embed)
    // labels every file it fetches as SubRip: it gets the `.srt` form, as from Jellyfin.
    let lists = |class: &str| {
        entries
            .iter()
            .any(|(f, method)| sub_format_class(f) == class && method == "external")
    };
    let embeds = entries.iter().any(|(_, method)| method == "embed");
    if lists("srt") && !lists("vtt") && !embeds {
        for m in streams.iter_mut().filter(|m| {
            m.kind == MediaStreamType::Subtitle
                && m.delivery_method == Some(SubtitleDeliveryMethod::External)
        }) {
            if let Some(u) = m.delivery_url.as_mut()
                && let Some(base) = u.strip_suffix("Stream.vtt")
            {
                *u = format!("{base}Stream.srt");
            }
        }
    }
}

/// The subtitle addresses of a play answer carry the asker's key like Jellyfin's
/// (`"?ApiKey=" + accessToken` in `StreamInfo`), and like the transcode address beside them: a video
/// player sends no header, and the grant that lets it in without one is gone after a restart.
/// `token` holds only letters, digits, `-` and `_`.
pub fn key_in_subtitle_addresses(streams: &mut [MediaStream], token: &str) {
    for url in streams.iter_mut().filter_map(|m| m.delivery_url.as_mut()) {
        url.push_str("?ApiKey=");
        url.push_str(token);
    }
}

fn display_title(s: &StreamRow, kind: MediaStreamType) -> String {
    let codec = s.codec.as_deref().unwrap_or("").to_ascii_uppercase();
    match kind {
        MediaStreamType::Video => {
            let res = s.height.map(|h| format!("{h}p")).unwrap_or_default();
            format!("{res} {codec}").trim().to_owned()
        }
        MediaStreamType::Audio => {
            let lang = s.language.as_deref().unwrap_or("Und");
            let layout = s.channel_layout.clone().unwrap_or_default();
            format!("{lang} - {codec} - {layout}")
                .trim_end_matches([' ', '-'])
                .to_owned()
        }
        _ => {
            let lang = s.language.as_deref().unwrap_or("Und");
            format!("{lang} - {codec}")
        }
    }
}

/// `user_dto` plus the avatar tag: `PrimaryImageTag` is set only while an avatar file exists.
pub fn user_dto_for(core: &engine_core::Core, u: &User) -> UserDto {
    let mut d = user_dto(core.server_id(), u);
    d.id = core.public_user_id(u.id);
    d.primary_image_tag = core.avatar_tag(u.id);
    d
}

/// [`user_dto_for`] for the sign-in that asks. A PIN sign-in of an administrator is no
/// administrator (SEC-15), so it must not be told that it is: apps show their server pages by this
/// field and every one of them would be refused.
pub fn user_dto_seen_by(core: &engine_core::Core, u: &User, admin: bool) -> UserDto {
    let mut d = user_dto_for(core, u);
    if !admin && let Some(p) = d.policy.as_mut() {
        p.is_administrator = false;
        p.enable_live_tv_management = u.policy.enable_live_tv_management;
    }
    d
}

pub fn user_dto(server: Id, u: &User) -> UserDto {
    let p = &u.policy;
    let policy = UserPolicy {
        is_administrator: p.is_administrator,
        is_hidden: p.is_hidden,
        is_disabled: p.is_disabled,
        enable_all_folders: p.enable_all_folders,
        enabled_folders: p.enabled_folders.clone(),
        enable_all_devices: p.enable_all_devices,
        enable_media_playback: p.enable_media_playback,
        enable_audio_playback_transcoding: p.enable_transcoding,
        enable_video_playback_transcoding: p.enable_transcoding,
        enable_playback_remuxing: p.enable_transcoding,
        enable_content_downloading: p.enable_content_downloading,
        enable_remote_access: p.enable_remote_access,
        enable_live_tv_access: p.is_administrator || p.enable_live_tv_access,
        enable_live_tv_management: p.is_administrator || p.enable_live_tv_management,
        enable_content_deletion: p.enable_content_deletion,
        enable_user_preference_access: true,
        enable_remote_control_of_other_users: false,
        enable_shared_device_control: true,
        force_remote_source_transcoding: false,
        enable_sync_transcoding: true,
        enable_media_conversion: true,
        enable_all_channels: true,
        invalid_login_attempt_count: 0,
        enable_public_sharing: true,
        enable_collection_management: false,
        enable_subtitle_management: false,
        enable_lyric_management: false,
        max_parental_rating: p
            .parental_rating
            .as_deref()
            .and_then(engine_domain::rating_age)
            .map(i32::from),
        login_attempts_before_lockout: p.login_attempts_before_lockout,
        max_active_sessions: i32::try_from(p.max_active_sessions).unwrap_or(i32::MAX),
        remote_client_bitrate_limit: i32::try_from(p.remote_client_bitrate_limit)
            .unwrap_or(i32::MAX),
        block_unrated_items: p
            .unrated_groups()
            .iter()
            .map(|u| u.name().to_owned())
            .collect(),
        enabled_devices: p.enabled_devices.clone(),
        enable_content_deletion_from_folders: p.enable_content_deletion_from_folders.clone(),
        blocked_tags: p.blocked_tags.clone(),
        allowed_tags: p.allowed_tags.clone(),
        access_schedules: p
            .access_schedules
            .iter()
            .enumerate()
            .map(|(i, a)| swiftly_proto::auth::AccessSchedule {
                id: i32::try_from(i).unwrap_or(0) + 1,
                user_id: Some(u.id),
                day_of_week: a.day_of_week.name().to_owned(),
                start_hour: f64::from(a.start_minute) / 60.0,
                end_hour: f64::from(a.end_minute) / 60.0,
            })
            .collect(),
        authentication_provider_id: "Swiftly.Engine.Auth".to_owned(),
        password_reset_provider_id: "Swiftly.Engine.Reset".to_owned(),
        sync_play_access: p.sync_play_access.name().to_owned(),
    };
    UserDto {
        name: u.name.clone(),
        server_id: server,
        id: u.id,
        primary_image_tag: None,
        has_password: u.asks_password(),
        has_configured_password: u.asks_password(),
        has_configured_easy_password: u.pin_hash.is_some(),
        last_login_date: u.last_login_at.map(format_unix_ms),
        last_activity_date: u.last_login_at.map(format_unix_ms),
        configuration: Some({
            let mut c = u.config.clone();
            if let Some(o) = c.as_object_mut() {
                o.remove(engine_core::DISPLAY_PREFS_KEY);
                o.remove(engine_core::HOME_LAYOUT_KEY);
                o.remove(engine_core::ARRIVALS_KEY);
                for key in engine_core::APP_CARD_KEYS {
                    o.remove(key);
                }
                o.remove(engine_core::TRACKS_KEY);
            }
            serde_json::from_value(c).unwrap_or_default()
        }),
        policy: Some(policy),
    }
}

#[cfg(test)]
mod subtitle_tests {
    use super::*;
    use engine_domain::{FileKind, FileRow, Tier1Info};

    fn st(idx: u32, kind: StreamKind, codec: &str) -> StreamRow {
        StreamRow {
            idx,
            kind: Some(kind),
            codec: Some(codec.into()),
            ..StreamRow::default()
        }
    }

    #[test]
    fn text_is_external_bitmap_is_embedded_unknown_is_dropped() {
        let id = Id::from_bytes([7; 16]);
        let view = SourceView {
            file: FileRow {
                id,
                dir_id: id,
                name: "a.mkv".into(),
                size: 1,
                mtime_ns: 1,
                kind: FileKind::Video,
                item_id: Some(id),
                part_no: None,
                version_label: None,
                probe_tier: 1,
                missing_since: None,
                unreadable_since: None,
                inode: None,
            },
            info: Some(Tier1Info {
                container: "matroska,webm".into(),
                duration_ms: Some(1),
                bitrate: None,
                streams: vec![
                    st(0, StreamKind::Video, "h264"),
                    st(1, StreamKind::Audio, "aac"),
                    st(2, StreamKind::Subtitle, "ass"),
                    st(3, StreamKind::Subtitle, "hdmv_pgs_subtitle"),
                    st(4, StreamKind::Subtitle, "dvd_subtitle"),
                    st(5, StreamKind::Subtitle, "eia_608"),
                ],
                tags: None,
            }),
            external: vec![],
            path: None,
            disc_parts: vec![],
            cue: None,
            wish: None,
        };
        let d = source_dto(&view, false).unwrap();
        let m = |i: usize| &d.media_streams[i];
        assert_eq!(m(2).delivery_method, Some(SubtitleDeliveryMethod::External));
        assert!(m(2).is_text_subtitle_stream && m(2).supports_external_stream);
        assert_eq!(
            m(2).delivery_url.as_deref(),
            Some(format!("/Videos/{id}/{id}/Subtitles/2/0/Stream.vtt").as_str())
        );
        for i in [3, 4] {
            assert_eq!(
                m(i).delivery_method,
                Some(SubtitleDeliveryMethod::Embed),
                "{i}"
            );
            assert!(!m(i).is_text_subtitle_stream && !m(i).supports_external_stream);
            assert!(m(i).delivery_url.is_none());
        }
        assert_eq!(m(5).delivery_method, Some(SubtitleDeliveryMethod::Drop));
    }

    #[test]
    fn device_profile_decides_embed_or_external() {
        let mk = |codec: &str| {
            let mut v = vec![stream_dto(&st(2, StreamKind::Subtitle, codec)).unwrap()];
            v[0].delivery_method = Some(SubtitleDeliveryMethod::External);
            v[0].delivery_url = Some("/x/Stream.vtt".into());
            v
        };
        let run = |codec: &str, p: serde_json::Value| {
            let mut v = mk(codec);
            apply_subtitle_profile(&mut v, &p);
            (v[0].delivery_method, v[0].delivery_url.clone())
        };
        let embed = serde_json::json!({"SubtitleProfiles": [{"Format": "srt", "Method": "Embed"}]});
        // `subrip` and `srt` are one format.
        assert_eq!(
            run("subrip", embed.clone()),
            (Some(SubtitleDeliveryMethod::Embed), None)
        );
        // Format not listed: stays External.
        assert_eq!(run("ass", embed).0, Some(SubtitleDeliveryMethod::External));
        // External listed first wins; no SubtitleProfiles: unchanged.
        let ext_first = serde_json::json!({"SubtitleProfiles": [
            {"Format": "srt", "Method": "External"}, {"Format": "srt", "Method": "Embed"}]});
        assert_eq!(
            run("srt", ext_first).0,
            Some(SubtitleDeliveryMethod::External)
        );
        assert_eq!(
            run("srt", serde_json::json!({})).0,
            Some(SubtitleDeliveryMethod::External)
        );
    }
}
