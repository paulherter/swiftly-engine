//! `parse_video`: path -> movie or episode facts.

use crate::episode::{Allow, EpMatch, find_episode};
use crate::ext::split_ext;
use crate::ids::scan_tags;
use crate::text::{lower_chars, slice, tokenize};
use crate::title::{CleanOpts, Cleaned, clean_title};
use crate::{
    Confidence, ExtraKind, FileKind, LibraryKind, NameKind, NamingContext, ParsedName, RelPath,
    StubKind, classify_extra, extension_kind, normalize_title, parse_season_dir,
    parse_season_dir_in,
};

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn stub_kind(stem: &str) -> Option<StubKind> {
    for t in tokenize(&stem.chars().collect::<Vec<_>>()) {
        match t.lower.as_str() {
            "dvd" => return Some(StubKind::Dvd),
            "hddvd" => return Some(StubKind::HdDvd),
            "bluray" | "brrip" | "bd25" | "bd50" => return Some(StubKind::BluRay),
            "vhs" => return Some(StubKind::Vhs),
            "hdtv" | "pdtv" | "dsr" => return Some(StubKind::Tv),
            _ => {}
        }
    }
    None
}

/// Drops `[...]` groups (release tags) from an episode tail.
fn strip_brackets(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in s.chars() {
        match c {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Drops an explicit CRC32 group (`[7620E503]`, `(7620e503)`): eight hex digits in brackets.
fn strip_crc(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let close = match c[i] {
            '[' => ']',
            '(' => ')',
            _ => '\0',
        };
        if close != '\0'
            && i + 9 < c.len()
            && c[i + 9] == close
            && c[i + 1..i + 9].iter().all(char::is_ascii_hexdigit)
        {
            i += 10;
            continue;
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

fn movie_opts() -> CleanOpts {
    CleanOpts {
        find_year: true,
        exempt_first: true,
    }
}

pub fn parse_video(path: &RelPath, ctx: &NamingContext) -> ParsedName {
    let comps = path.components();
    let Some((file, dirs)) = comps.split_last() else {
        return ParsedName::default();
    };
    // A DVD folder (`Movie (2010)/VIDEO_TS/VTS_01_1.VOB`) or a Blu-ray folder
    // (`Movie (2010)/BDMV/STREAM/00001.m2ts`) is one movie named by its parent folder; the file
    // names inside carry no title.
    let cut = match dirs {
        [.., d] if d.eq_ignore_ascii_case("VIDEO_TS") => 1,
        [.., b, s] if b.eq_ignore_ascii_case("BDMV") && s.eq_ignore_ascii_case("STREAM") => 2,
        _ => 0,
    };
    let video_ts = cut > 0;
    let dirs = &dirs[..dirs.len() - cut];
    let (stem, ext) = split_ext(file);
    let mut out = ParsedName {
        file_kind: ext.map_or(FileKind::Other, extension_kind),
        ..ParsedName::default()
    };
    out.extra_kind = classify_extra(path, "");

    let tags = scan_tags(stem);
    out.provider_ids = tags.ids.clone();
    let work = if video_ts {
        String::new()
    } else {
        collapse(&tags.text)
    };

    if ext.is_some_and(|e| e.eq_ignore_ascii_case("disc")) {
        out.file_kind = FileKind::DiscStub;
        out.stub = stub_kind(stem);
    }

    // Season folder (a plain number only counts below the top level).
    let season_dir = dirs.iter().enumerate().rev().find_map(|(i, d)| {
        let r = if i == 0 {
            parse_season_dir(d)
        } else {
            parse_season_dir_in(d, ctx)
        };
        r.map(|s| (i, s.number))
    });
    let tv = matches!(ctx.library, LibraryKind::Shows | LibraryKind::Mixed);
    let dir_extra = dirs.iter().any(|d| crate::extras::dir_is_extras(d));
    let named_trailer = matches!(alnum_key(stem).as_str(), "trailer" | "sample" | "theme");
    if tv && !video_ts && !dir_extra && !named_trailer && out.stub.is_none() {
        let chars: Vec<char> = collapse(&strip_crc(&work)).chars().collect();
        let lower = lower_chars(&chars);
        let allow = Allow {
            tv: ctx.library == LibraryKind::Shows || season_dir.is_some(),
            optimistic: ctx.library == LibraryKind::Shows || season_dir.is_some(),
            has_season_dir: season_dir.is_some(),
        };
        let has_group = chars.first() == Some(&'[');
        if let Some(m) = find_episode(&lower, has_group, allow) {
            // `Show S01E01-trailer` stays an extra of that episode; `- Extra` after spaces is a title.
            let tail = slice(&chars, m.end, chars.len());
            if out.extra_kind.is_some() && !tail.starts_with('-') {
                out.extra_kind = None;
            }
            return episode(out, &chars, m, dirs, season_dir.map(|s| s.1), ctx);
        }
    }
    movie(out, &work, tags.edition, dirs, ctx)
}

fn dir_title(
    dirs: &[&str],
    ctx: &NamingContext,
) -> (String, Option<u16>, Vec<(crate::Provider, String)>) {
    for (i, d) in dirs.iter().enumerate().rev() {
        let is_season = if i == 0 {
            parse_season_dir(d)
        } else {
            parse_season_dir_in(d, ctx)
        }
        .is_some();
        if is_season || crate::extras::dir_is_extras(d) {
            continue;
        }
        let tags = scan_tags(d);
        let c = clean_title(&collapse(&tags.text), &movie_opts());
        return (c.title, c.year, tags.ids);
    }
    (String::new(), None, Vec::new())
}

fn episode(
    mut out: ParsedName,
    chars: &[char],
    m: EpMatch,
    dirs: &[&str],
    dir_season: Option<u32>,
    ctx: &NamingContext,
) -> ParsedName {
    out.kind = NameKind::Episode;
    out.season = m.season;
    out.episode = m.episode;
    out.ep_end = m.ep_end;
    out.abs_ep = m.abs;
    out.air_date = m.date;
    out.confidence = m.confidence();
    if let (Some(raw), Some(ds)) = (m.glued, dir_season) {
        out.season = Some(ds);
        out.episode = Some(if raw / 100 == ds { raw % 100 } else { raw });
    }
    // Anime in a season folder: the number is the episode of that season.
    if out.season.is_none() && dir_season.is_some() && (m.abs.is_some() || m.episode.is_some()) {
        out.season = dir_season;
        if out.episode.is_none() {
            out.episode = out.abs_ep.take();
        }
    }
    let name_src = slice(chars, 0, m.start);
    let name = if m.leading {
        Cleaned::default()
    } else {
        clean_title(&name_src, &movie_opts())
    };
    let (dt, dy, dids) = dir_title(dirs, ctx);
    // `Show/Season 1/Folge 5.mkv`: the word in front of the number is no name of a show.
    let word_only = matches!(
        name.title.to_lowercase().as_str(),
        "folge" | "teil" | "episode" | "episodio" | "épisode" | "aflevering" | "avsnitt" | "afsnit"
    );
    if name.title.is_empty() || (word_only && !dt.is_empty()) {
        out.title = dt;
        out.year = dy;
    } else {
        // `[Group][Title][04]`: the title is the last bracket group before the number.
        let t = name.title.as_str();
        out.title = match t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            Some(inner) if !inner.contains(['[', ']']) => normalize_title(inner),
            _ => name.title.clone(),
        };
        out.year = name.year.or(if alnum_key(&out.title) == alnum_key(&dt) {
            dy
        } else {
            None
        });
    }
    if out.provider_ids.is_empty() {
        out.provider_ids = dids;
    }
    let tail = strip_brackets(&slice(chars, m.end, chars.len()));
    let t = clean_title(
        &tail,
        &CleanOpts {
            find_year: false,
            exempt_first: false,
        },
    );
    out.episode_title = Some(t.title).filter(|s| s.chars().any(char::is_alphabetic));
    if out.extra_kind.is_some() {
        out.episode_title = None;
    }
    out.title = normalize_title(&out.title);
    out
}

fn movie(
    mut out: ParsedName,
    work: &str,
    tag_edition: Option<String>,
    dirs: &[&str],
    ctx: &NamingContext,
) -> ParsedName {
    out.kind = if matches!(ctx.library, LibraryKind::Music | LibraryKind::Shows) {
        NameKind::Unknown
    } else {
        NameKind::Movie
    };
    let c = clean_title(work, &movie_opts());
    out.title = c.title.clone();
    out.year = c.year;
    out.edition = tag_edition.or(c.edition.clone());
    out.part = c.part;
    out.is_3d = c.is_3d;
    if c.extra_suffix && out.extra_kind.is_none() {
        let low = work.to_lowercase();
        let w = low
            .rsplit(['-', '.', '_', ' '])
            .next()
            .unwrap_or("")
            .trim_end_matches(|ch: char| ch.is_ascii_digit())
            .to_string();
        out.extra_kind = Some(match w.as_str() {
            "trailer" => ExtraKind::Trailer,
            "sample" => ExtraKind::Sample,
            "scene" => ExtraKind::Scene,
            "clip" => ExtraKind::Clip,
            "interview" => ExtraKind::Interview,
            "behindthescenes" => ExtraKind::BehindTheScenes,
            "deleted" | "deletedscene" => ExtraKind::DeletedScene,
            "featurette" => ExtraKind::Featurette,
            "short" => ExtraKind::Short,
            _ => ExtraKind::Other,
        });
    }

    // Folder context: multi-disc folder, then the movie folder.
    let mut dirs: Vec<&str> = dirs.to_vec();
    let mut disc_dir_used = false;
    if let Some(last) = dirs.last() {
        let dc = clean_title(&collapse(&scan_tags(last).text), &movie_opts());
        if dc.part.is_some() && dc.title.is_empty() {
            out.part = out.part.or(dc.part);
            dirs.pop();
            disc_dir_used = true;
        }
    }
    let folder = dirs
        .last()
        .filter(|d| !crate::extras::dir_is_extras(d))
        .copied();
    if let Some(d) = folder {
        let dt = scan_tags(d);
        let dwork = collapse(&dt.text);
        let dc = clean_title(&dwork, &movie_opts());
        if out.provider_ids.is_empty() {
            out.provider_ids = dt.ids.clone();
        }
        let same = alnum_key(&dc.title) == alnum_key(&out.title);
        if disc_dir_used || out.title.is_empty() || (same && out.year.is_none()) {
            if !dc.title.is_empty() {
                out.title = dc.title.clone();
            }
            out.year = out.year.or(dc.year);
        }
        if out.edition.is_none() && dt.edition.is_some() {
            out.edition = dt.edition;
        }
        // Alternate version of the folder's movie: `Name (2010) - 1080p.mkv`.
        let (ws, ds) = (work.to_lowercase(), dwork.to_lowercase());
        if out.extra_kind.is_none()
            && !ds.is_empty()
            && ws.len() > ds.len()
            && ws.starts_with(&ds)
            && !disc_dir_used
            && out.stub.is_none()
            && out.kind == NameKind::Movie
        {
            let rest: String = work.chars().skip(dwork.chars().count()).collect();
            if rest.trim_start().starts_with(['-', '_', '.', '[', '(']) {
                let label = rest
                    .trim_matches(|ch: char| {
                        matches!(
                            ch,
                            ' ' | '-' | '_' | '.' | '[' | ']' | '(' | ')' | '{' | '}'
                        )
                    })
                    .to_string();
                let part_only = out.part.is_some()
                    && clean_title(&format!("x {label}"), &movie_opts())
                        .part
                        .is_some();
                if !label.is_empty() && !part_only {
                    out.version_label = Some(label);
                    if !dc.title.is_empty() {
                        out.title = dc.title.clone();
                    }
                    out.year = out.year.or(dc.year);
                }
            }
        }
    }
    out.confidence = if out.year.is_some() || !out.provider_ids.is_empty() {
        Confidence::Strict
    } else {
        Confidence::Optimistic
    };
    out.title = normalize_title(&out.title);
    out
}
