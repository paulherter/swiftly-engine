//! ffprobe JSON (`-show_streams -show_format -show_chapters`) to the domain's `Tier1Info`.
//! Pure, never panics, caps every string and the stream count. Covers MED-01..13, 15, 19, 20
//! of the lessons file where the domain has a column for it (field order, rotation and sample
//! aspect ratio of a video stream have their own table).

use engine_domain::{Gain, MusicTags, ProbeError, StreamKind, StreamRow, Tier1Info};
use serde_json::Value;

const MAX_STREAMS: usize = 512;
const MAX_CHAPTERS: usize = 4096;
const MAX_TEXT: usize = 512;

/// One chapter, times in milliseconds (MED-20: fractional starts are rounded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub start_ms: i64,
    pub end_ms: i64,
    pub title: Option<String>,
}

/// Parses the JSON ffprobe printed. Anything that is not an object with at least one stream is
/// `Corrupt`.
pub fn parse_ffprobe_json(bytes: &[u8]) -> Result<Tier1Info, ProbeError> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| ProbeError::Corrupt)?;
    let format = root.get("format");
    let raw_streams = root
        .get("streams")
        .and_then(Value::as_array)
        .ok_or(ProbeError::Corrupt)?;
    if raw_streams.is_empty() {
        return Err(ProbeError::Corrupt);
    }
    let mut streams: Vec<StreamRow> = raw_streams
        .iter()
        .take(MAX_STREAMS)
        .enumerate()
        .map(|(i, s)| stream_row(s, i as u32))
        .collect();

    let format_bitrate = format
        .and_then(|f| num_i64(f.get("bit_rate")?))
        .filter(|b| *b > 0);
    fix_bitrates(&mut streams, format_bitrate);

    let format_name = format
        .and_then(|f| f.get("format_name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let container = container_name(format_name, &streams);

    let duration_of = |v: &Value| {
        v.get("duration")
            .and_then(secs_ms)
            .or_else(|| v.get("tags").and_then(tag_duration))
    };
    let duration_ms = format
        .and_then(duration_of)
        .or_else(|| raw_streams.iter().filter_map(duration_of).max())
        .filter(|d| *d >= 0);

    Ok(Tier1Info {
        container,
        duration_ms,
        bitrate: format_bitrate,
        tags: music_tags(format, raw_streams, &streams),
        streams,
    })
}

/// Tag value by case-insensitive key from the format, then from the audio streams (ogg/opus keep
/// theirs there).
fn tag_of(format: Option<&Value>, raw: &[Value], keys: &[&str]) -> Option<String> {
    let holders = format.into_iter().chain(raw.iter());
    for h in holders {
        let Some(t) = h.get("tags").and_then(Value::as_object) else {
            continue;
        };
        for k in keys {
            for (name, v) in t {
                if name.eq_ignore_ascii_case(k)
                    && let Some(s) = v.as_str()
                {
                    let s = text(s);
                    if !s.trim().is_empty() {
                        return Some(s.trim().to_owned());
                    }
                }
            }
        }
    }
    None
}

/// A ReplayGain number: `-6.52 dB`, `+3.1`, `0.98` (no unit). Not finite or absurd values give `None`.
fn gain_number(v: &str) -> Option<f64> {
    let t = v.trim();
    let t = t
        .get(t.len().saturating_sub(2)..)
        .filter(|u| u.eq_ignore_ascii_case("db"))
        .map_or(t, |_| &t[..t.len() - 2]);
    t.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Opus `R128_*_GAIN`: a signed Q7.8 number in dB relative to -23 LUFS; +5 dB moves it to the
/// -18 LUFS reference of ReplayGain 2.
fn r128_gain(v: &str) -> Option<f64> {
    let q: i32 = v.trim().parse().ok()?;
    Some(f64::from(q) / 256.0 + 5.0).filter(|g| g.abs() <= 60.0)
}

/// ReplayGain from `REPLAYGAIN_*` (ID3 TXXX, Vorbis, MP4 freeform: ffprobe shows all as tags) or,
/// for Opus, `R128_TRACK_GAIN`/`R128_ALBUM_GAIN`. Real ReplayGain tags win over R128.
fn gain_of(format: Option<&Value>, raw: &[Value]) -> Option<Gain> {
    let get = |k: &[&str]| tag_of(format, raw, k);
    let db = |k: &str| {
        get(&[k])
            .and_then(|v| gain_number(&v))
            .filter(|g| g.abs() <= 60.0)
    };
    let peak = |k: &str| {
        get(&[k])
            .and_then(|v| gain_number(&v))
            .filter(|p| *p >= 0.0)
    };
    let g = Gain {
        track_db: db("replaygain_track_gain")
            .or_else(|| get(&["r128_track_gain"]).and_then(|v| r128_gain(&v))),
        album_db: db("replaygain_album_gain")
            .or_else(|| get(&["r128_album_gain"]).and_then(|v| r128_gain(&v))),
        track_peak: peak("replaygain_track_peak"),
        album_peak: peak("replaygain_album_peak"),
    };
    (g != Gain::default()).then_some(g)
}

/// The most lyrics text kept per file (characters).
pub const MAX_LYRICS: usize = 64 * 1024;

/// Embedded lyrics from the tags ffprobe shows: `lyrics` (ID3 USLT, also `lyrics-eng` with a
/// language, and MP4 `\u{a9}lyr`), `unsyncedlyrics` and `lyrics` of Vorbis/FLAC comments,
/// `syncedlyrics`. Line breaks stay; other control characters go. A synced list wins over plain.
fn lyrics_of(format: Option<&Value>, raw: &[Value]) -> Option<String> {
    let mut plain: Option<String> = None;
    for h in format.into_iter().chain(raw.iter()) {
        let Some(t) = h.get("tags").and_then(Value::as_object) else {
            continue;
        };
        for (name, v) in t {
            let n = name.to_ascii_lowercase();
            let ok = matches!(
                n.as_str(),
                "lyrics" | "unsyncedlyrics" | "unsynced lyrics" | "syncedlyrics" | "uslt"
            ) || n.starts_with("lyrics-")
                || n.starts_with("uslt-");
            let Some(s) = v.as_str().filter(|_| ok) else {
                continue;
            };
            let s = lyrics_text(s);
            if s.is_empty() {
                continue;
            }
            if n == "syncedlyrics" || looks_synced(&s) {
                return Some(s);
            }
            plain.get_or_insert(s);
        }
    }
    plain
}

/// Whether a lyrics text has LRC time stamps (`[01:23.45]`).
pub fn looks_synced(s: &str) -> bool {
    s.lines().any(|l| {
        let Some(rest) = l.trim_start().strip_prefix('[') else {
            return false;
        };
        let Some((stamp, _)) = rest.split_once(']') else {
            return false;
        };
        let mut parts = stamp.splitn(2, ':');
        let (min, sec) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        !min.is_empty()
            && min.chars().all(|c| c.is_ascii_digit())
            && sec.chars().next().is_some_and(|c| c.is_ascii_digit())
            && sec
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == ':')
    })
}

/// Lyrics text with `\r\n` as `\n`, no other control characters, cut at `MAX_LYRICS`.
pub fn lyrics_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .take(MAX_LYRICS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `3/12` or `3` to 3; zero is no number.
fn tag_number(s: &str) -> Option<u32> {
    let head = s.split('/').next()?.trim();
    head.parse::<u32>().ok().filter(|n| *n > 0)
}

/// The first MusicBrainz id (a UUID) of a tag value; a tag can list several, separated.
fn mbid(raw: &str) -> Option<String> {
    let first = raw.split([';', '/', ',', '\0', '\\']).next()?.trim();
    let ok = first.len() == 36
        && first.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    ok.then(|| first.to_ascii_lowercase())
}

/// Fixes mojibake in the text tags of one file; the detector sees all fields together.
fn repair_charset(
    title: &mut Option<String>,
    artist: &mut Option<String>,
    album_artist: &mut Option<String>,
    album: &mut Option<String>,
    genres: &mut [String],
) {
    let mut fields: Vec<&mut String> = Vec::new();
    fields.extend(title.iter_mut());
    fields.extend(artist.iter_mut());
    fields.extend(album_artist.iter_mut());
    fields.extend(album.iter_mut());
    fields.extend(genres.iter_mut());
    crate::charset::repair_fields(&mut fields);
}

/// The music tags of an audio-only file; `None` for video or a file without any of them.
fn music_tags(format: Option<&Value>, raw: &[Value], streams: &[StreamRow]) -> Option<MusicTags> {
    if streams.iter().any(|s| s.kind == Some(StreamKind::Video)) {
        return None;
    }
    let get = |k: &[&str]| tag_of(format, raw, k);
    let year = get(&["date", "year", "originaldate", "originalyear"]).and_then(|d| {
        let y: String = d.trim().chars().take(4).collect();
        y.parse::<u16>().ok().filter(|y| (1000..=9999).contains(y))
    });
    let genres = get(&["genre"])
        .map(|g| {
            let mut out: Vec<String> = Vec::new();
            for p in g.split([';', '|', '/', '\\']) {
                let p = p.trim();
                if !p.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(p)) {
                    out.push(p.to_owned());
                }
            }
            out
        })
        .unwrap_or_default();
    let mut title = get(&["title"]);
    let mut artist = get(&["artist"]);
    let mut album_artist = get(&["album_artist", "albumartist"]);
    let mut album = get(&["album"]);
    let mut genres = genres;
    repair_charset(
        &mut title,
        &mut artist,
        &mut album_artist,
        &mut album,
        &mut genres,
    );
    let tags = MusicTags {
        title,
        artist,
        album_artist,
        album,
        disc: get(&["disc", "discnumber"]).and_then(|d| tag_number(&d)),
        track: get(&["track", "tracknumber"]).and_then(|d| tag_number(&d)),
        year,
        genres,
        mb_artist_id: get(&["musicbrainz_artistid", "musicbrainz artist id"])
            .and_then(|v| mbid(&v)),
        mb_album_artist_id: get(&["musicbrainz_albumartistid", "musicbrainz album artist id"])
            .and_then(|v| mbid(&v)),
        mb_track_id: get(&["musicbrainz_releasetrackid", "musicbrainz release track id"])
            .and_then(|v| mbid(&v)),
        mb_recording_id: get(&["musicbrainz_trackid", "musicbrainz track id"])
            .and_then(|v| mbid(&v)),
        isrc: get(&["isrc", "tsrc"]).and_then(|v| {
            // Some files carry more than one.
            let first = v.split([';', '/', ',', '\0', '\\']).next()?;
            engine_domain::playlist_import::clean_isrc(first)
        }),
        mb_album_id: get(&["musicbrainz_albumid", "musicbrainz album id"]).and_then(|v| mbid(&v)),
        mb_release_group_id: get(&["musicbrainz_releasegroupid", "musicbrainz release group id"])
            .and_then(|v| mbid(&v)),
        compilation: get(&["compilation", "tcmp", "cpil"]).is_some_and(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        }),
        lyrics: lyrics_of(format, raw),
        gain: gain_of(format, raw),
        exif: None,
    };
    (tags != MusicTags::default()).then_some(tags)
}

/// The chapters of an ffprobe JSON, in order. Bad input gives an empty list.
pub fn parse_chapters(bytes: &[u8]) -> Vec<Chapter> {
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let Some(list) = root.get("chapters").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_CHAPTERS)
        .filter_map(|c| {
            let start = c.get("start_time").and_then(secs_ms)?;
            let end = c.get("end_time").and_then(secs_ms).unwrap_or(start);
            let title = c
                .get("tags")
                .and_then(|t| t.get("title"))
                .and_then(Value::as_str)
                .map(text);
            Some(Chapter {
                start_ms: start,
                end_ms: end.max(start),
                title,
            })
        })
        .collect()
}

fn stream_row(s: &Value, idx: u32) -> StreamRow {
    let codec_type = s.get("codec_type").and_then(Value::as_str).unwrap_or("");
    let disp = |name: &str| {
        s.get("disposition")
            .and_then(|d| d.get(name))
            .and_then(num_i64)
            .is_some_and(|v| v != 0)
    };
    let kind = match codec_type {
        // MED-07: cover art in an mp3/flac is an attachment, the file stays audio.
        "video" if disp("attached_pic") => Some(StreamKind::Attachment),
        "video" => Some(StreamKind::Video),
        "audio" => Some(StreamKind::Audio),
        "subtitle" => Some(StreamKind::Subtitle),
        "attachment" => Some(StreamKind::Attachment),
        _ => None,
    };
    let tags = s.get("tags");
    let tag = |name: &str| -> Option<String> {
        let t = tags?.as_object()?;
        t.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.as_str())
            .map(text)
            .filter(|v| !v.is_empty())
    };
    let mut row = StreamRow {
        idx: s
            .get("index")
            .and_then(num_i64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(idx),
        kind,
        codec: str_of(s, "codec_name"),
        profile: str_of(s, "profile"),
        level: s
            .get("level")
            .and_then(num_i64)
            .filter(|l| *l > 0)
            .and_then(|l| i32::try_from(l).ok()),
        language: tag("language").map(|l| normalise_language(&l)),
        title: tag("title")
            .or_else(|| tag("handler_name").filter(|h| !generic_handler(h)))
            // An attachment (a font) is known by its file name.
            .or_else(|| {
                (codec_type == "attachment")
                    .then(|| tag("filename"))
                    .flatten()
            }),
        is_default: disp("default"),
        is_forced: disp("forced"),
        is_hi: disp("hearing_impaired"),
        bit_rate: s.get("bit_rate").and_then(num_i64).filter(|b| *b > 0),
        ..StreamRow::default()
    };
    if matches!(kind, Some(StreamKind::Video | StreamKind::Attachment)) && codec_type == "video" {
        row.width = u32_of(s, "width");
        row.height = u32_of(s, "height");
        row.bit_depth = bit_depth(s);
        row.frame_rate = frame_rate(s);
        row.color_primaries = str_of(s, "color_primaries");
        row.color_transfer = str_of(s, "color_transfer");
        row.color_space = str_of(s, "color_space");
        row.color_range = str_of(s, "color_range");
        if kind == Some(StreamKind::Video) {
            hdr_fields(s, &mut row);
            row.field_order = field_order(s);
            row.rotation = rotation(s);
            row.sar = sar(s);
        }
    }
    if codec_type == "audio" {
        row.channels = u32_of(s, "channels");
        row.sample_rate = s
            .get("sample_rate")
            .and_then(num_i64)
            .and_then(|v| u32::try_from(v).ok());
        row.channel_layout = str_of(s, "channel_layout");
        row.bit_depth = bit_depth(s);
    }
    row
}

/// ffprobe's `field_order`, kept for the four interlaced orders and `progressive`.
fn field_order(s: &Value) -> Option<String> {
    let f = s.get("field_order")?.as_str()?.trim().to_ascii_lowercase();
    matches!(f.as_str(), "progressive" | "tt" | "bb" | "tb" | "bt").then_some(f)
}

/// Rotation to apply clockwise (0, 90, 180, 270) from the display matrix (ffprobe prints it
/// counter-clockwise) or the old `rotate` tag. Anything but a quarter turn is `None`; no rotation
/// at all is `None` too.
fn rotation(s: &Value) -> Option<i32> {
    let from_matrix = s
        .get("side_data_list")
        .and_then(Value::as_array)
        .and_then(|l| {
            l.iter().find(|d| {
                d.get("side_data_type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("Display Matrix"))
            })
        })
        .and_then(|d| d.get("rotation"))
        // ffprobe prints it as a number, older builds as a string.
        .and_then(|r| r.as_f64().or_else(|| r.as_str()?.trim().parse().ok()))
        .map(|ccw| -ccw);
    let from_tag = || {
        s.get("tags")?
            .get("rotate")?
            .as_str()?
            .trim()
            .parse::<f64>()
            .ok()
    };
    let deg = from_matrix.or_else(from_tag)?;
    if !deg.is_finite() {
        return None;
    }
    let quarter = (deg / 90.0).round();
    if (deg - quarter * 90.0).abs() > 1.0 {
        return None;
    }
    let cw = (quarter as i64).rem_euclid(4) as i32 * 90;
    (cw != 0).then_some(cw)
}

/// Sample aspect ratio `n:d`; `0:1`, `1:1` and junk are unknown or square: `None`.
fn sar(s: &Value) -> Option<String> {
    let (n, d) = s.get("sample_aspect_ratio")?.as_str()?.split_once(':')?;
    let (n, d) = (n.trim().parse::<u32>().ok()?, d.trim().parse::<u32>().ok()?);
    (n > 0 && d > 0 && n != d && n < 100_000 && d < 100_000).then(|| format!("{n}:{d}"))
}

fn hdr_fields(s: &Value, row: &mut StreamRow) {
    let side = |needle: &str| -> Option<&Value> {
        s.get("side_data_list")?.as_array()?.iter().find(|d| {
            d.get("side_data_type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains(needle))
        })
    };
    let dovi = side("DOVI configuration record");
    if let Some(d) = dovi {
        row.dv_profile = u32_of(d, "dv_profile");
        row.dv_level = u32_of(d, "dv_level");
        row.dv_bl_compat_id = u32_of(d, "dv_bl_signal_compatibility_id");
        row.dv_el_present = d.get("el_present_flag").and_then(num_i64).map(|v| v != 0);
    }
    if side("SMPTE2094-40").is_some() || side("HDR10+").is_some() {
        row.hdr10plus = Some(true);
    }
    let transfer = row.color_transfer.as_deref().unwrap_or("");
    row.video_range = Some(
        if dovi.is_some() {
            "DolbyVision"
        } else if transfer == "smpte2084" && row.hdr10plus == Some(true) {
            "HDR10Plus"
        } else if transfer == "smpte2084" {
            "HDR10"
        } else if transfer == "arib-std-b67" {
            "HLG"
        } else {
            "SDR"
        }
        .to_owned(),
    );
}

/// MED-06: `bits_per_raw_sample`, else the number in `pix_fmt` (`yuv420p10le` -> 10).
fn bit_depth(s: &Value) -> Option<u32> {
    if let Some(b) = s
        .get("bits_per_raw_sample")
        .and_then(num_i64)
        .filter(|b| *b > 0)
    {
        return u32::try_from(b).ok();
    }
    if let Some(b) = s
        .get("bits_per_sample")
        .and_then(num_i64)
        .filter(|b| *b > 0)
    {
        return u32::try_from(b).ok();
    }
    let fmt = s.get("pix_fmt").and_then(Value::as_str)?;
    // `yuv420p10le`: the digits after the `p` are the depth; `yuv420p` has none (8 bit).
    let after_p = fmt.split_once('p').map(|(_, rest)| rest).unwrap_or("");
    let depth: String = after_p.chars().take_while(char::is_ascii_digit).collect();
    if let Ok(d) = depth.parse::<u32>() {
        return Some(d);
    }
    (fmt.starts_with("yuv") || fmt.starts_with("nv") || fmt == "gray" || fmt.ends_with("24"))
        .then_some(8)
}

fn frame_rate(s: &Value) -> Option<f64> {
    for key in ["avg_frame_rate", "r_frame_rate"] {
        let Some(v) = s.get(key).and_then(Value::as_str) else {
            continue;
        };
        let (n, d) = v.split_once('/').unwrap_or((v, "1"));
        let (Ok(n), Ok(d)) = (n.trim().parse::<f64>(), d.trim().parse::<f64>()) else {
            continue;
        };
        if n > 0.0 && d > 0.0 {
            let fps = n / d;
            if fps.is_finite() && fps < 1000.0 {
                return Some((fps * 1000.0).round() / 1000.0);
            }
        }
    }
    None
}

/// MED-01 / MED-02: a video without its own bitrate gets the format bitrate minus all audio
/// (unknown if one audio bitrate is unknown); a lone audio stream takes the format bitrate.
fn fix_bitrates(streams: &mut [StreamRow], format: Option<i64>) {
    let Some(total) = format else { return };
    let audio: Vec<Option<i64>> = streams
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Audio))
        .map(|s| s.bit_rate)
        .collect();
    let has_video = streams.iter().any(|s| s.kind == Some(StreamKind::Video));
    if !has_video && audio.len() == 1 && audio[0].is_none() {
        if let Some(s) = streams
            .iter_mut()
            .find(|s| s.kind == Some(StreamKind::Audio))
        {
            s.bit_rate = Some(total);
        }
        return;
    }
    if has_video && audio.iter().all(Option::is_some) {
        let audio_sum: i64 = audio.iter().flatten().sum();
        let rest = total - audio_sum;
        let mut videos = streams
            .iter_mut()
            .filter(|s| s.kind == Some(StreamKind::Video));
        if let (Some(v), None) = (videos.next(), videos.next())
            && v.bit_rate.is_none()
            && rest > 0
        {
            v.bit_rate = Some(rest);
        }
    }
}

/// MED-03 / MED-04.
fn container_name(format_name: &str, streams: &[StreamRow]) -> String {
    let first = format_name.split(',').next().unwrap_or("").trim();
    match first {
        "matroska" => {
            let webm_only = streams.iter().all(|s| {
                matches!(
                    s.codec.as_deref(),
                    Some("vp8" | "vp9" | "av1" | "opus" | "vorbis" | "webvtt")
                )
            });
            if webm_only && streams.iter().any(|s| s.kind == Some(StreamKind::Video)) {
                "webm".to_owned()
            } else {
                "mkv".to_owned()
            }
        }
        "mov" => "mp4".to_owned(),
        "mpegts" => "ts".to_owned(),
        "mpegvideo" => "mpeg".to_owned(),
        "" => "unknown".to_owned(),
        other => text(other),
    }
}

/// Bibliographic codes to the terminological one, region and script dropped (MED-15). `und`
/// stays.
fn normalise_language(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let base = lower.split(['-', '_']).next().unwrap_or("");
    let mapped = match base {
        "chi" => "zho",
        "fre" => "fra",
        "ger" => "deu",
        "dut" => "nld",
        "cze" => "ces",
        "gre" => "ell",
        "ice" => "isl",
        "per" => "fas",
        "rum" => "ron",
        "slo" => "slk",
        "alb" => "sqi",
        "arm" => "hye",
        "baq" => "eus",
        "bur" => "mya",
        "geo" => "kat",
        "mac" => "mkd",
        "may" => "msa",
        "tib" => "bod",
        "wel" => "cym",
        other => other,
    };
    if mapped.is_empty() {
        "und".to_owned()
    } else {
        text(mapped)
    }
}

/// MED-09.
fn generic_handler(h: &str) -> bool {
    let l = h.to_ascii_lowercase();
    [
        "soundhandler",
        "videohandler",
        "subtitlehandler",
        "core media",
        "iso media",
        "mainconcept",
        "gpac",
    ]
    .iter()
    .any(|g| l.contains(g))
}

/// MED-13: `DURATION` tag `00:42:10.123456789`.
fn tag_duration(tags: &Value) -> Option<i64> {
    let obj = tags.as_object()?;
    let raw = obj
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("duration"))?
        .1
        .as_str()?;
    let mut parts = raw.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || ![h, m, s].iter().all(|v| v.is_finite() && *v >= 0.0) {
        return None;
    }
    let ms = (h * 3600.0 + m * 60.0 + s) * 1000.0;
    (ms < 1e12).then_some(ms.round() as i64)
}

fn secs_ms(v: &Value) -> Option<i64> {
    let secs = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (secs.is_finite() && (0.0..1e9).contains(&secs)).then(|| (secs * 1000.0).round() as i64)
}

fn num_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.abs() < 9e15)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn u32_of(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(num_i64)
        .filter(|n| *n > 0)
        .and_then(|n| u32::try_from(n).ok())
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(text)
        .filter(|s| !s.is_empty() && s != "unknown" && s != "unspecified")
}

/// Caps a string at `MAX_TEXT` chars and drops control characters.
fn text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod mbid_tests {
    use super::mbid;

    #[test]
    fn only_a_uuid_counts_and_the_first_of_several() {
        assert_eq!(
            mbid("5B11F4CE-A62D-471E-81FC-A69A8278C7DA; 11111111-2222-3333-4444-555555555555"),
            Some("5b11f4ce-a62d-471e-81fc-a69a8278c7da".into())
        );
        assert_eq!(mbid("not-an-id"), None);
        assert_eq!(mbid(""), None);
    }
}
