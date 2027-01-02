//! Domain to v1 DTO mapping and the opaque cursors.

use engine_core::ItemView;
use engine_domain::{ItemRow, Library, ScanState, SyncChange, SyncPos, UserItemData};
use swiftly_proto::v1 as w;

pub fn kind(k: engine_domain::ItemKind) -> w::ItemKind {
    use engine_domain::ItemKind as K;
    match k {
        K::Movie => w::ItemKind::Movie,
        K::Video => w::ItemKind::Video,
        K::Series => w::ItemKind::Series,
        K::Season => w::ItemKind::Season,
        K::Episode => w::ItemKind::Episode,
        K::Collection => w::ItemKind::Collection,
        K::Artist => w::ItemKind::Artist,
        K::Album => w::ItemKind::Album,
        K::Track => w::ItemKind::Track,
        K::Photo => w::ItemKind::Photo,
        K::PhotoAlbum => w::ItemKind::PhotoAlbum,
        K::Book => w::ItemKind::Book,
        K::AudioBook => w::ItemKind::AudioBook,
        _ => w::ItemKind::Unknown,
    }
}

fn lib_kind(k: engine_domain::LibraryKind) -> w::LibraryKind {
    use engine_domain::LibraryKind as K;
    match k {
        K::Movies => w::LibraryKind::Movies,
        K::Shows => w::LibraryKind::Shows,
        K::Music => w::LibraryKind::Music,
        K::Videos => w::LibraryKind::Videos,
        K::Photos => w::LibraryKind::Photos,
        K::Mixed => w::LibraryKind::Mixed,
        K::Books => w::LibraryKind::Books,
        _ => w::LibraryKind::Unknown,
    }
}

pub fn library(l: &Library) -> w::Library {
    let scan_state = match &l.state {
        ScanState::Idle => "idle",
        ScanState::Done { .. } => "done",
        ScanState::Failed { .. } => "failed",
        ScanState::Offline => "offline",
        _ => "scanning",
    };
    let (scan_done, scan_total) = match &l.state {
        ScanState::Parsing { done, total } | ScanState::Probing { done, total } => {
            (Some(*done), Some(*total))
        }
        _ => (None, None),
    };
    let unread: Vec<w::UnreadFiles> = match &l.state {
        ScanState::Done { stats } => stats
            .unread
            .iter()
            .map(|c| w::UnreadFiles {
                ext: c.ext.clone(),
                count: c.count,
                reason: serde_json::to_value(c.reason)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                text: c.reason.text().to_owned(),
            })
            .collect(),
        _ => Vec::new(),
    };
    let unread_text = match &l.state {
        ScanState::Done { stats } => engine_domain::unread_summary(&stats.unread),
        _ => None,
    };
    w::Library {
        id: l.id,
        name: l.name.clone(),
        kind: lib_kind(l.kind),
        scan_state: scan_state.into(),
        last_scan_at: l.last_scan_at,
        rev: l.rev,
        scan_done,
        scan_total,
        unread,
        unread_text,
    }
}

pub fn user_data(d: &UserItemData) -> w::UserData {
    w::UserData {
        played: d.played,
        play_count: d.play_count,
        position_ms: d.position_ms,
        position_file_id: d.position_file.filter(|_| d.position_ms > 0),
        is_favorite: d.is_favorite,
        last_played_at: d.last_played_at,
        unplayed_count: None,
        rating: d.rating,
    }
}

pub fn item_row(r: &ItemRow, data: Option<&UserItemData>) -> w::Item {
    w::Item {
        id: r.id,
        library_id: r.library_id,
        kind: kind(r.kind),
        parent_id: r.parent_id,
        title: r.title.clone(),
        sort_title: r.sort_title.clone(),
        original_title: r.original_title.clone(),
        year: r.year,
        overview: r.overview.clone(),
        runtime_ms: r.runtime_ms,
        official_rating: r.official_rating.clone(),
        community_rating: r.community_rating,
        season_number: r.numbers.and_then(|n| n.season),
        episode_number: r.numbers.and_then(|n| n.episode),
        episode_number_end: r.numbers.and_then(|n| n.end_episode),
        added_at: r.added_at,
        modified_at: r.modified_at,
        rev: r.rev,
        files: r
            .files
            .iter()
            .filter(|f| f.missing_since.is_none())
            .map(|f| w::MediaFile {
                id: f.id,
                name: f.name.clone(),
                size: f.size,
                container: None,
                duration_ms: None,
                item_id: f.item_id.filter(|i| *i != r.id),
                bitrate: None,
                version_label: f.version_label.clone(),
                streams: Vec::new(),
                optimized: None,
            })
            .collect(),
        user_data: data.map(user_data),
        image: None,
        images: Default::default(),
        collections: Vec::new(),
        genres: Vec::new(),
        studios: Vec::new(),
        locked_fields: Vec::new(),
        premiere_at: None,
        provider_ids: Default::default(),
        taglines: Vec::new(),
        child_count: None,
        recursive_item_count: None,
        local_trailer_count: None,
        remote_trailers: Vec::new(),
        location_type: None,
    }
}

/// The wire kind of a stored image kind, or `None` for one the API does not name.
fn image_kind(stored: &str) -> Option<&'static str> {
    match stored.to_ascii_lowercase().as_str() {
        "primary" | "poster" => Some("primary"),
        "backdrop" | "fanart" => Some("backdrop"),
        "logo" | "clearlogo" => Some("logo"),
        "thumb" => Some("thumb"),
        "banner" => Some("banner"),
        "art" | "clearart" => Some("art"),
        "disc" => Some("disc"),
        _ => None,
    }
}

/// The own pictures of an item: the first of each kind; an unfilled field stays out.
pub(crate) fn image_refs(
    images: &[engine_domain::ImageRow],
) -> std::collections::BTreeMap<String, w::ImageRef> {
    let mut sorted: Vec<&engine_domain::ImageRow> = images.iter().collect();
    sorted.sort_by_key(|i| i.idx);
    let mut out = std::collections::BTreeMap::new();
    for i in sorted {
        let Some(k) = image_kind(&i.kind) else {
            continue;
        };
        out.entry(k.to_owned()).or_insert_with(|| w::ImageRef {
            tag: i.tag.clone(),
            blurhash: i.blurhash.clone().filter(|b| !b.is_empty()),
            color: i.dominant_rgb.map(|c| format!("#{:06x}", c & 0x00ff_ffff)),
            width: i.width,
            height: i.height,
        });
    }
    out
}

/// The series of these episodes by episode id, out of `series`.
pub(crate) fn series_of_episodes<'a>(
    items: impl Iterator<Item = &'a ItemView>,
    series: &[ItemView],
) -> std::collections::BTreeMap<String, w::HomeSeries> {
    items
        .filter(|v| v.row.kind == engine_domain::ItemKind::Episode)
        .filter_map(|v| {
            let id = v.series.as_ref()?.0;
            let of = series.iter().find(|s| s.row.id == id)?;
            let of = w::HomeSeries {
                id: of.row.id,
                title: of.row.title.clone(),
                rev: of.row.rev,
                images: image_refs(&of.images),
            };
            Some((v.row.id.to_string(), of))
        })
        .collect()
}

pub fn item_view(v: &ItemView) -> w::Item {
    let mut i = item_row(&v.row, v.data.as_ref());
    i.images = image_refs(&v.images);
    i.image = i.images.get("primary").cloned();
    // A series or season counts its unplayed episodes even before anyone played one of them.
    if let Some(n) = v.unplayed {
        let d = i.user_data.get_or_insert(w::UserData {
            played: false,
            play_count: 0,
            position_ms: 0,
            position_file_id: None,
            is_favorite: false,
            last_played_at: None,
            unplayed_count: None,
            rating: None,
        });
        d.unplayed_count = Some(n);
        d.played |= v.all_played();
    }
    // A photo grid groups by the date taken, so lists carry it for photos.
    if v.row.kind == engine_domain::ItemKind::Photo {
        i.premiere_at = v.row.premiere_at;
    }
    // The detail call knows the probed header data.
    for f in &mut i.files {
        if let Some(s) = v.sources.iter().find(|s| s.file.id == f.id)
            && let Some(info) = &s.info
        {
            f.container = Some(info.container.clone());
            f.duration_ms = info.duration_ms;
            f.bitrate = info.bitrate;
        }
        if let Some(s) = v.sources.iter().find(|s| s.file.id == f.id)
            && let Some(src) = engine_api_jellyfin::dto::source_dto(s, false)
        {
            f.streams = src.media_streams.iter().filter_map(stream).collect();
        }
    }
    i
}

/// The detail call: the item plus genres and studios (lists leave them out).
pub fn item_detail(v: &ItemView) -> w::Item {
    let mut i = item_view(v);
    i.genres = v.genres.clone();
    i.studios = v
        .studios
        .iter()
        .map(|n| w::StudioRef {
            id: engine_api_jellyfin::dto::studio_id(n),
            name: n.clone(),
        })
        .collect();
    let r = &v.row;
    i.premiere_at = r.premiere_at;
    i.provider_ids = r
        .provider_ids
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
        .collect();
    i.taglines = r.tagline.iter().cloned().collect();
    if let Some(c) = v.counts {
        i.child_count = Some(c.children);
        i.recursive_item_count = Some(c.recursive);
    }
    i.local_trailer_count = Some(v.counts.map_or(0, |c| c.trailers));
    i.remote_trailers = v
        .trailers
        .iter()
        .map(|t| w::RemoteTrailer {
            url: t.url(),
            name: t.name.clone(),
            language: t.language.clone(),
        })
        .collect();
    i.location_type = Some("FileSystem".to_owned());
    i
}

/// A Jellyfin media stream as the v1 stream (the same values, typed).
fn stream(m: &swiftly_proto::media::MediaStream) -> Option<w::Stream> {
    use swiftly_proto::MediaStreamType as T;
    let kind = match m.kind {
        T::Video => w::StreamKind::Video,
        T::Audio => w::StreamKind::Audio,
        T::Subtitle => w::StreamKind::Subtitle,
        _ => return None,
    };
    let u = |x: Option<i32>| x.and_then(|x| u32::try_from(x).ok());
    Some(w::Stream {
        index: u32::try_from(m.index).ok()?,
        kind,
        codec: m.codec.clone(),
        language: m.language.clone(),
        title: m.title.clone(),
        display_title: m.display_title.clone(),
        is_default: m.is_default,
        is_forced: m.is_forced,
        is_external: m.is_external,
        is_hearing_impaired: m.is_hearing_impaired,
        is_text: m.is_text_subtitle_stream,
        width: u(m.width),
        height: u(m.height),
        frame_rate: m.average_frame_rate,
        bitrate: m.bit_rate,
        bit_depth: u(m.bit_depth),
        profile: m.profile.clone(),
        level: m.level,
        hdr_type: (kind == w::StreamKind::Video)
            .then(|| m.video_range_type.map(|r| r.as_str().to_owned()))
            .flatten(),
        dv_profile: u(m.dv_profile),
        channels: u(m.channels),
        channel_layout: m.channel_layout.clone(),
        sample_rate: u(m.sample_rate),
        color_transfer: m.color_transfer.clone(),
        color_primaries: m.color_primaries.clone(),
    })
}

pub fn extra(v: &ItemView) -> w::Extra {
    use engine_domain::ExtraType as T;
    let images = image_refs(&v.images);
    w::Extra {
        id: v.row.id,
        kind: match engine_domain::extra_type_of(&v.row.logical_key) {
            Some(T::Trailer) => w::ExtraKind::Trailer,
            Some(T::BehindTheScenes) => w::ExtraKind::BehindTheScenes,
            Some(T::DeletedScene) => w::ExtraKind::DeletedScene,
            Some(T::Featurette) => w::ExtraKind::Featurette,
            Some(T::Interview) => w::ExtraKind::Interview,
            Some(T::Scene) => w::ExtraKind::Scene,
            Some(T::Short) => w::ExtraKind::Short,
            Some(T::Clip) => w::ExtraKind::Clip,
            Some(T::Other) => w::ExtraKind::Other,
            _ => w::ExtraKind::Unknown,
        },
        title: v.row.title.clone(),
        runtime_ms: v.row.runtime_ms,
        image: images.get("primary").cloned(),
    }
}

pub fn change(c: &SyncChange) -> Option<w::Change> {
    Some(match c {
        SyncChange::Item(r) => w::Change::Item {
            item: item_row(r, None),
        },
        SyncChange::ItemRemoved { id, library } => w::Change::ItemRemoved {
            id: *id,
            library_id: *library,
        },
        SyncChange::UserData { item, data } => w::Change::UserData {
            item_id: *item,
            data: user_data(data),
        },
        SyncChange::Library(l) => w::Change::Library {
            library: library(l),
        },
        SyncChange::LibraryRemoved { id } => w::Change::LibraryRemoved { id: *id },
        _ => return None,
    })
}

/// Sync cursor text: `g<generation>.<epoch>.<seq>` in hex. Clients treat it as opaque.
pub fn cursor_to_string(p: SyncPos) -> String {
    format!("g{:x}.{:x}.{:x}", p.generation, p.epoch, p.seq)
}

pub fn parse_cursor(s: &str) -> Option<SyncPos> {
    let rest = s.strip_prefix('g')?;
    let mut it = rest.split('.');
    let generation = u64::from_str_radix(it.next()?, 16).ok()?;
    let epoch = u32::from_str_radix(it.next()?, 16).ok()?;
    let seq = u64::from_str_radix(it.next()?, 16).ok()?;
    it.next().is_none().then_some(SyncPos {
        generation,
        epoch,
        seq,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trip() {
        let p = SyncPos {
            generation: 7,
            epoch: 2,
            seq: 0xabcdef,
        };
        assert_eq!(parse_cursor(&cursor_to_string(p)), Some(p));
        assert_eq!(parse_cursor("nonsense"), None);
        assert_eq!(parse_cursor("g1.2.3.4"), None);
    }
}
