//! Items as OpenSubsonic objects: `Child` (a song or a folder), `ArtistID3`, `AlbumID3`. Only
//! what the engine knows is sent; the id of every object is the item's own id.

use engine_api_jellyfin::dto::performing_artist_id;
use engine_core::ItemView;
use engine_domain::{Id, ItemKind, StreamKind};
use serde_json::{Map, Value, json};

pub type Obj = Map<String, Value>;

pub fn id_of(v: &ItemView) -> String {
    v.row.id.to_string()
}

/// `2024-05-17T09:30:00.000Z` from Unix milliseconds.
pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

fn put(o: &mut Obj, key: &str, v: Option<Value>) {
    if let Some(v) = v {
        o.insert(key.to_owned(), v);
    }
}

/// The picture id of an item (the one `getCoverArt` takes): an album's own, a song's album, an
/// artist's own; nothing when there is no picture.
pub fn cover_id(v: &ItemView) -> Option<String> {
    match v.row.kind {
        ItemKind::Track => {
            let (id, _) = v.music.as_ref()?.album.as_ref()?;
            v.music
                .as_ref()?
                .album_image_tag
                .is_some()
                .then(|| id.to_string())
        }
        _ => v
            .images
            .iter()
            .any(|i| matches!(i.kind.as_str(), "primary" | "poster"))
            .then(|| id_of(v)),
    }
}

fn starred(v: &ItemView) -> Option<Value> {
    v.data
        .as_ref()
        .filter(|d| d.is_favorite)
        .map(|d| json!(iso(d.favorited_at.unwrap_or(d.updated_at))))
}

/// The person's 1 to 5 stars (stored 0 to 10; a thumb up of another app is 10).
pub fn stars(v: &ItemView) -> Option<u8> {
    let r = v.data.as_ref()?.rating.filter(|r| *r > 0.0)?;
    Some((r / 2.0).ceil().clamp(1.0, 5.0) as u8)
}

fn content_type(suffix: &str) -> &'static str {
    match suffix {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "m4b" | "mp4" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "wma" => "audio/x-ms-wma",
        "aif" | "aiff" => "audio/aiff",
        _ => "audio/octet-stream",
    }
}

fn genres(v: &ItemView, o: &mut Obj) {
    if let Some(first) = v.genres.first() {
        o.insert("genre".into(), json!(first));
        o.insert(
            "genres".into(),
            Value::Array(v.genres.iter().map(|g| json!({"name": g})).collect()),
        );
    }
}

fn artists_of(v: &ItemView, o: &mut Obj) {
    if let Some((id, name)) = v.music.as_ref().and_then(|m| m.artist.as_ref()) {
        let one = json!({"id": id.to_string(), "name": name});
        o.insert("artistId".into(), json!(id.to_string()));
        o.insert("displayArtist".into(), json!(name));
        o.insert("artists".into(), json!([one.clone()]));
        o.insert("albumArtists".into(), json!([one]));
        o.insert("displayAlbumArtist".into(), json!(name));
    }
    // A track whose artist tag names someone else than the album artist: "A feat. B" lists
    // both people (the shared splitter; band names with "," or "&" stay whole). The one who is
    // the album artist keeps their real id.
    if let Some(m) = &v.music
        && let Some(t) = &m.track_artist
    {
        o.insert("displayArtist".into(), json!(t));
        o.insert("artists".into(), json!(track_artists(t, m.artist.as_ref())));
    }
}

/// The people a track's artist tag names, as OpenSubsonic `ArtistID3` stubs. The API demands an
/// id for each: a guest gets the one the Jellyfin API uses, which `getArtist` opens
/// (`browse::who`).
fn track_artists(tag: &str, album_artist: Option<&(Id, String)>) -> Vec<Value> {
    let mut names = engine_core::split_artist_names(tag);
    if names.is_empty() {
        names.push(tag.to_owned());
    }
    names
        .into_iter()
        .map(|n| match album_artist {
            Some((id, an)) if engine_core::artist_key(an) == engine_core::artist_key(&n) => {
                json!({"id": id.to_string(), "name": n})
            }
            _ => json!({"id": performing_artist_id(&n).to_string(), "name": n}),
        })
        .collect()
}

/// A song.
pub fn song(v: &ItemView) -> Obj {
    let mut o = Obj::new();
    let file = v
        .sources
        .first()
        .map(|s| &s.file)
        .or_else(|| v.row.files.first());
    let info = v.sources.first().and_then(|s| s.info.as_ref());
    let name = file.map_or("", |f| f.name.as_str());
    let suffix = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    o.insert("id".into(), json!(id_of(v)));
    o.insert("isDir".into(), json!(false));
    o.insert("title".into(), json!(v.row.title));
    o.insert("isVideo".into(), json!(false));
    o.insert("type".into(), json!("music"));
    o.insert("mediaType".into(), json!("song"));
    if let Some((id, name)) = v.music.as_ref().and_then(|m| m.album.as_ref()) {
        o.insert("parent".into(), json!(id.to_string()));
        o.insert("albumId".into(), json!(id.to_string()));
        o.insert("album".into(), json!(name));
    }
    if let Some(name) = v
        .music
        .as_ref()
        .and_then(|m| m.track_artist.as_ref().or(m.artist.as_ref().map(|a| &a.1)))
    {
        o.insert("artist".into(), json!(name));
    }
    artists_of(v, &mut o);
    if let Some(n) = v.row.numbers {
        put(&mut o, "track", n.episode.map(|t| json!(t)));
        put(&mut o, "discNumber", n.season.map(|d| json!(d)));
    }
    put(&mut o, "year", v.row.year.map(|y| json!(y)));
    genres(v, &mut o);
    put(&mut o, "coverArt", cover_id(v).map(Value::String));
    if let Some(f) = file {
        o.insert("size".into(), json!(f.size));
        o.insert("suffix".into(), json!(suffix));
        o.insert("contentType".into(), json!(content_type(&suffix)));
        // A virtual path: artist, album and file name; never where the file lies on the disk.
        let (artist, album) = (
            v.music
                .as_ref()
                .and_then(|m| m.artist.as_ref())
                .map_or("", |a| a.1.as_str()),
            v.music
                .as_ref()
                .and_then(|m| m.album.as_ref())
                .map_or("", |a| a.1.as_str()),
        );
        o.insert("path".into(), json!(format!("{artist}/{album}/{name}")));
    }
    let ms = info.and_then(|i| i.duration_ms).or(v.row.runtime_ms);
    put(&mut o, "duration", ms.map(|ms| json!(ms / 1000)));
    put(
        &mut o,
        "bitRate",
        info.and_then(|i| i.bitrate).map(|b| json!(b / 1000)),
    );
    if let Some(a) = info.and_then(|i| i.streams.iter().find(|s| s.kind == Some(StreamKind::Audio)))
    {
        put(&mut o, "bitDepth", a.bit_depth.map(|b| json!(b)));
        put(&mut o, "samplingRate", a.sample_rate.map(|b| json!(b)));
        put(&mut o, "channelCount", a.channels.map(|b| json!(b)));
    }
    // OpenSubsonic `replayGain`: the file tags, else the loudness the night job measured.
    if let Some(g) = v.music.as_ref().and_then(|m| m.gain) {
        let mut r = Obj::new();
        put(&mut r, "trackGain", g.track_db.map(|x| json!(x)));
        put(&mut r, "albumGain", g.album_db.map(|x| json!(x)));
        put(&mut r, "trackPeak", g.track_peak.map(|x| json!(x)));
        put(&mut r, "albumPeak", g.album_peak.map(|x| json!(x)));
        o.insert("replayGain".into(), Value::Object(r));
    }
    o.insert("created".into(), json!(iso(v.row.added_at)));
    o.insert("sortName".into(), json!(v.row.sort_title));
    if let Some(d) = &v.data {
        o.insert("playCount".into(), json!(d.play_count));
        put(&mut o, "played", d.last_played_at.map(|t| json!(iso(t))));
    }
    put(&mut o, "userRating", stars(v).map(|n| json!(n)));
    put(&mut o, "starred", starred(v));
    o
}

/// An album as a folder (`Child` with `isDir`).
pub fn album_dir(v: &ItemView) -> Obj {
    let mut o = Obj::new();
    o.insert("id".into(), json!(id_of(v)));
    o.insert("isDir".into(), json!(true));
    o.insert("title".into(), json!(v.row.title));
    o.insert("album".into(), json!(v.row.title));
    if let Some((id, name)) = v.music.as_ref().and_then(|m| m.artist.as_ref()) {
        o.insert("parent".into(), json!(id.to_string()));
        o.insert("artist".into(), json!(name));
    }
    put(&mut o, "year", v.row.year.map(|y| json!(y)));
    genres(v, &mut o);
    put(&mut o, "coverArt", cover_id(v).map(Value::String));
    o.insert("created".into(), json!(iso(v.row.added_at)));
    if let Some(d) = &v.data {
        o.insert("playCount".into(), json!(d.play_count));
    }
    put(&mut o, "userRating", stars(v).map(|n| json!(n)));
    put(&mut o, "starred", starred(v));
    o
}

/// An artist as a folder.
pub fn artist_dir(v: &ItemView) -> Obj {
    let mut o = Obj::new();
    o.insert("id".into(), json!(id_of(v)));
    o.insert("isDir".into(), json!(true));
    o.insert("title".into(), json!(v.row.title));
    o.insert("coverArt".into(), json!(id_of(v)));
    put(&mut o, "userRating", stars(v).map(|n| json!(n)));
    put(&mut o, "starred", starred(v));
    o
}

/// `AlbumID3`; `songs` is the exact count when the caller has it.
pub fn album(v: &ItemView, songs: Option<(u32, i64)>) -> Obj {
    let mut o = Obj::new();
    o.insert("id".into(), json!(id_of(v)));
    o.insert("name".into(), json!(v.row.title));
    o.insert("title".into(), json!(v.row.title));
    if let Some((id, name)) = v.music.as_ref().and_then(|m| m.artist.as_ref()) {
        o.insert("artist".into(), json!(name));
        o.insert("artistId".into(), json!(id.to_string()));
    }
    artists_of(v, &mut o);
    put(&mut o, "coverArt", cover_id(v).map(Value::String));
    let count = songs
        .map(|s| s.0)
        .or_else(|| v.counts.map(|c| c.children))
        .unwrap_or(0);
    let secs = songs.map_or_else(|| v.row.runtime_ms.unwrap_or(0) / 1000, |s| s.1);
    o.insert("songCount".into(), json!(count));
    o.insert("duration".into(), json!(secs));
    o.insert("created".into(), json!(iso(v.row.added_at)));
    put(&mut o, "year", v.row.year.map(|y| json!(y)));
    genres(v, &mut o);
    o.insert("sortName".into(), json!(v.row.sort_title));
    if let Some(d) = &v.data {
        o.insert("playCount".into(), json!(d.play_count));
        put(&mut o, "played", d.last_played_at.map(|t| json!(iso(t))));
    }
    put(&mut o, "userRating", stars(v).map(|n| json!(n)));
    put(&mut o, "starred", starred(v));
    o
}

/// `ArtistID3`.
pub fn artist(v: &ItemView) -> Obj {
    let mut o = Obj::new();
    o.insert("id".into(), json!(id_of(v)));
    o.insert("name".into(), json!(v.row.title));
    // The artist id: `getCoverArt` answers it with the artist's own picture, else an album cover.
    o.insert("coverArt".into(), json!(id_of(v)));
    o.insert(
        "albumCount".into(),
        json!(v.counts.map_or(0, |c| c.children)),
    );
    o.insert("sortName".into(), json!(v.row.sort_title));
    put(&mut o, "userRating", stars(v).map(|n| json!(n)));
    put(&mut o, "starred", starred(v));
    o
}

#[cfg(test)]
mod tests {
    use super::{iso, performing_artist_id, track_artists};
    use engine_domain::Id;
    use serde_json::json;

    #[test]
    fn a_guest_clause_lists_every_person_and_band_names_stay_whole() {
        let id = Id::from_bytes([3; 16]);
        let album = (id, "Daft Punk".to_owned());
        let guest = |n: &str| json!({"id": performing_artist_id(n).to_string(), "name": n});
        assert_eq!(
            track_artists(
                "Daft Punk feat. Pharrell Williams & Nile Rodgers",
                Some(&album)
            ),
            vec![
                json!({"id": id.to_string(), "name": "Daft Punk"}),
                guest("Pharrell Williams"),
                guest("Nile Rodgers"),
            ]
        );
        assert_eq!(
            track_artists("Earth, Wind & Fire", None),
            vec![guest("Earth, Wind & Fire")]
        );
        assert_eq!(
            track_artists("Bob Marley & The Wailers", None),
            vec![guest("Bob Marley & The Wailers")]
        );
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(iso(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }
}
