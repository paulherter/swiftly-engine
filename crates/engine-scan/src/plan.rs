//! Turns walked files into an item plan: names are parsed, files grouped into leaf items
//! (movie, episode, track, video) and the containers above them (series, season, artist,
//! album). Pure: no repositories, no disk.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_domain::namesakes::Namesakes;
use engine_domain::{Confidence, ExtraType, ItemKind, LibraryKind, Numbers, Provider};
use swiftly_naming::{self as naming, NameKind, NamingContext, RelPath};

mod artists;
mod books;
mod steps;
pub(crate) use books::{group_dir, is_book_ext};
pub(crate) use steps::{FIRST_STEP, MusicSteps, cuts};

use self::artists::{Filed, Who};
use crate::keys;
use crate::walk::{DirListing, WalkFile};

pub(crate) struct LeafFile {
    pub dir: PathBuf,
    pub file: WalkFile,
    pub part_no: Option<u32>,
    pub version_label: Option<String>,
}

pub(crate) struct Leaf {
    pub kind: ItemKind,
    /// `content_key` of the container above, if any.
    pub parent: Option<String>,
    pub logical: String,
    /// The logical key as the engine built it before NFC normalisation, from the same raw names.
    /// `None` when it is the same.
    pub legacy: Option<String>,
    pub content: String,
    pub title: String,
    pub year: Option<i32>,
    pub numbers: Option<Numbers>,
    pub confidence: Confidence,
    pub provider_ids: Vec<(Provider, String)>,
    pub files: Vec<LeafFile>,
    /// Books and audiobooks: author, narrator, series and ids read from names and sidecars.
    pub book: Option<engine_domain::BookMeta>,
    /// Tracks: a lyric sidecar (`.lrc`, `.elrc`, `.txt` with the file's stem) lies next to the
    /// file or the tags hold lyrics.
    pub has_lyrics: bool,
    /// Tracks cut from an album file by a cue sheet.
    pub cue: Option<CueLeaf>,
}

/// A track that is a slice of one audio file. The first slice's leaf holds the file; the others
/// name it by the `content` key of that leaf.
#[derive(Debug, Clone)]
pub(crate) struct CueLeaf {
    pub anchor: String,
    pub offset_ms: i64,
    pub duration_ms: Option<i64>,
}

/// Cue sheets and file lengths read before the plan (the plan itself touches no disk).
#[derive(Default)]
pub(crate) struct CueInput {
    /// Parsed sheets by `(folder, sheet file name)`.
    pub sheets: HashMap<(PathBuf, String), engine_media::cue::Cue>,
    /// Length of audio files by `(folder, file name)`, from the header read.
    pub durations: HashMap<(PathBuf, String), i64>,
}

#[derive(Clone)]
pub(crate) struct Container {
    pub kind: ItemKind,
    pub logical: String,
    /// See [`Leaf::legacy`].
    pub legacy: Option<String>,
    pub content: String,
    pub title: String,
    pub year: Option<i32>,
    pub numbers: Option<Numbers>,
    pub parent: Option<String>,
    pub provider_ids: Vec<(Provider, String)>,
}

/// An extra (trailer, featurette ...) found on disk. Its movie or series is looked up when it is
/// stored, so it also works when only the extras folder changed.
pub(crate) struct ExtraCand {
    pub kind: ExtraType,
    pub title: String,
    /// The folder that holds the movie's files (the extras folder's parent for `trailers/x.mkv`).
    pub owner: PathBuf,
    /// Normalized file name without its `-trailer` style suffix; picks one movie when several
    /// share the folder. Empty for files in an extras folder.
    pub hint: String,
    /// Logical key and top folder of the series, for an extra of a show.
    pub series: Option<(String, PathBuf)>,
    pub dir: PathBuf,
    pub file: WalkFile,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub containers: Vec<Container>,
    /// Stored artists without an id that turned out to be somebody: what their key goes on with
    /// behind `artist:` from now on.
    pub found: Vec<(engine_domain::Id, String)>,
    pub leaves: Vec<Leaf>,
    pub extra_cands: Vec<ExtraCand>,
    pub unmatched: u64,
    /// Extras the scanner does not keep (theme music, samples).
    pub extras: u64,
}

#[derive(Default)]
struct Builder {
    roots: Vec<PathBuf>,
    plan: Plan,
    container_at: HashMap<String, usize>,
    leaf_at: HashMap<String, usize>,
}

impl Builder {
    fn container(&mut self, c: Container) {
        match self.container_at.get(&c.content) {
            // The first file may carry no MusicBrainz tags while a later one does.
            Some(i) => {
                let have = &mut self.plan.containers[*i].provider_ids;
                for (p, id) in c.provider_ids {
                    if !have.iter().any(|(q, _)| *q == p) {
                        have.push((p, id));
                    }
                }
            }
            None => {
                self.container_at
                    .insert(c.content.clone(), self.plan.containers.len());
                self.plan.containers.push(c);
            }
        }
    }

    fn has_leaf(&self, group: &str) -> bool {
        self.leaf_at.contains_key(group)
    }

    fn leaf(&mut self, group: String, leaf: Leaf) {
        match self.leaf_at.get(&group) {
            Some(i) => {
                let target = &mut self.plan.leaves[*i];
                target.files.extend(leaf.files);
            }
            None => {
                self.leaf_at.insert(group, self.plan.leaves.len());
                self.plan.leaves.push(leaf);
            }
        }
    }
}

/// The folder an extras folder belongs to: `Movie (2020)/trailers/` -> `Movie (2020)/`.
fn owner_dir(roots: &[PathBuf], dir: &Path) -> PathBuf {
    let mut d = dir;
    while !roots.iter().any(|r| r == d)
        && d.file_name()
            .is_some_and(|n| naming::dir_is_extras(&n.to_string_lossy()))
    {
        match d.parent() {
            Some(p) => d = p,
            None => break,
        }
    }
    d.to_path_buf()
}

/// Logical key and folder of the series an extra lies in: the first folder below the root.
fn series_of(roots: &[PathBuf], dir: &Path) -> Option<(String, PathBuf)> {
    let root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())?;
    let first = dir.strip_prefix(root).ok()?.components().next()?;
    let name = first.as_os_str().to_string_lossy().into_owned();
    let top = root.join(first.as_os_str());
    let probe = RelPath::new(format!("{name}/Season 1/{name} S01E01.mkv"));
    let p = naming::parse_video(&probe, &NamingContext::new(naming::LibraryKind::Shows));
    if p.title.trim().is_empty() {
        return None;
    }
    let year = p.year.map(i32::from);
    let ids: Vec<_> = p
        .provider_ids
        .iter()
        .filter_map(|(pr, v)| keys::map_provider(*pr).map(|x| (x, v.clone())))
        .collect();
    Some((keys::series_logical(&p.title, year, &ids), top))
}

fn extra_type(k: naming::ExtraKind) -> Option<ExtraType> {
    use naming::ExtraKind as K;
    Some(match k {
        K::Trailer => ExtraType::Trailer,
        K::BehindTheScenes => ExtraType::BehindTheScenes,
        K::DeletedScene => ExtraType::DeletedScene,
        K::Featurette => ExtraType::Featurette,
        K::Interview => ExtraType::Interview,
        K::Scene => ExtraType::Scene,
        K::Short => ExtraType::Short,
        K::Clip => ExtraType::Clip,
        K::Other => ExtraType::Other,
        K::ThemeVideo | K::ThemeSong | K::Sample => return None,
    })
}

/// The file name without a trailing `-trailer` style suffix word, normalized.
fn extra_hint(stem: &str) -> String {
    let cut = stem
        .rfind(['-', '.', '_', ' '])
        .filter(|i| *i > 0)
        .map_or(stem, |i| &stem[..i]);
    keys::norm(cut)
}

impl Builder {
    fn extra(
        &mut self,
        k: naming::ExtraKind,
        lf: LeafFile,
        listing: &DirListing,
        owner: PathBuf,
        series: Option<(String, PathBuf)>,
    ) {
        let Some(kind) = extra_type(k) else {
            self.plan.extras += 1;
            return;
        };
        let in_folder = owner != listing.path;
        let title = stem(&lf.file.name).to_owned();
        self.plan.extra_cands.push(ExtraCand {
            kind,
            hint: if in_folder {
                String::new()
            } else {
                extra_hint(&title)
            },
            title,
            owner,
            series,
            dir: lf.dir,
            file: lf.file,
        });
    }
}

pub(crate) fn rel_path(roots: &[PathBuf], dir: &Path, name: &str) -> Option<RelPath> {
    let root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())?;
    let rest = dir.strip_prefix(root).ok()?;
    let mut s = String::new();
    for c in rest.components() {
        s.push_str(&c.as_os_str().to_string_lossy());
        s.push('/');
    }
    s.push_str(name);
    Some(RelPath::new(s))
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn air_date_ms(d: naming::AirDate) -> i64 {
    let y = i64::from(d.year) - i64::from(d.month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(d.month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d.day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400_000
}

fn confidence(c: naming::Confidence) -> Confidence {
    match c {
        naming::Confidence::Strict => Confidence::Strict,
        naming::Confidence::Optimistic => Confidence::Optimistic,
    }
}

pub(crate) fn build(
    kind: LibraryKind,
    music_enabled: bool,
    roots: &[PathBuf],
    listings: &[&DirListing],
    tags: &std::collections::HashMap<(PathBuf, String), engine_domain::MusicTags>,
    cues: &CueInput,
) -> Plan {
    if kind == LibraryKind::Music {
        if !music_enabled {
            return Plan::default();
        }
        let new = |_: &str| Ok(Namesakes::default());
        return MusicSteps::new(roots)
            .add(listings, tags, cues, &new)
            .unwrap_or_default();
    }
    let mut b = Builder {
        roots: roots.to_vec(),
        ..Builder::default()
    };
    if kind == LibraryKind::Books {
        books::plan(&mut b, listings);
        return b.plan;
    }
    for listing in listings {
        // Mixed: one folder is either a show (season folder or SxxEyy names) or a movie; a
        // single episode-named file makes the whole folder a show, as Jellyfin's resolvers do.
        let episodic = kind == LibraryKind::Mixed && folder_is_episodic(roots, listing);
        let disc = crate::walk::is_video_ts(&listing.path).then(|| main_title_set(listing));
        let bdmv = crate::walk::is_bdmv_stream(&listing.path).then(|| main_stream(listing));
        for f in &listing.files {
            let Some(rel) = rel_path(roots, &listing.path, &f.name) else {
                continue;
            };
            if naming::is_ignored_path(&rel) {
                continue;
            }
            // A Blu-ray folder is one movie: only its largest stream is the item. The other
            // `.m2ts` files (menus, extras, seamless-branch pieces) are neither items nor
            // alternate versions.
            if bdmv
                .as_ref()
                .is_some_and(|main| main.as_deref() != Some(f.name.as_str()))
            {
                continue;
            }
            let mut lf = LeafFile {
                dir: listing.path.clone(),
                file: f.clone(),
                part_no: None,
                version_label: None,
            };
            if f.kind == naming::FileKind::DiscPart {
                // A DVD folder is one movie: the VOBs of its main title set, in play order
                // (`part_no` keeps the order; they are no alternate versions). Menus, other
                // title sets and `.ifo` files are not items.
                let pos = disc
                    .as_ref()
                    .and_then(|keep| keep.iter().position(|n| *n == f.name));
                if let Some(pos) = pos
                    && matches!(kind, LibraryKind::Movies | LibraryKind::Mixed)
                {
                    lf.part_no = u32::try_from(pos + 1).ok();
                    movie(&mut b, &rel, lf, listing);
                }
                continue;
            }
            let is_audio = f.kind == naming::FileKind::Audio;
            match kind {
                _ if is_audio => {}
                LibraryKind::Movies => movie(&mut b, &rel, lf, listing),
                LibraryKind::Shows => {
                    episode(&mut b, &rel, lf, listing);
                }
                LibraryKind::Videos => video(&mut b, &rel, lf),
                LibraryKind::Photos => photos(&mut b, &rel, lf, listing),
                LibraryKind::Mixed => {
                    if episodic || is_episode(&rel) {
                        episode(&mut b, &rel, lf, listing);
                    } else {
                        movie(&mut b, &rel, lf, listing);
                    }
                }
                _ => {}
            }
        }
    }
    if kind == LibraryKind::Photos {
        folders_without_photos(&mut b.plan);
    }
    b.plan
}

/// A folder with no picture below it is a plain `Folder`, not a `PhotoAlbum`.
fn folders_without_photos(plan: &mut Plan) {
    let parent: HashMap<&str, Option<&str>> = plan
        .containers
        .iter()
        .map(|c| (c.content.as_str(), c.parent.as_deref()))
        .collect();
    let mut with_photo: std::collections::HashSet<String> = std::collections::HashSet::new();
    for l in plan.leaves.iter().filter(|l| l.kind == ItemKind::Photo) {
        let mut at = l.parent.as_deref();
        while let Some(p) = at {
            if !with_photo.insert(p.to_owned()) {
                break;
            }
            at = parent.get(p).copied().flatten();
        }
    }
    for c in &mut plan.containers {
        if c.kind == ItemKind::PhotoAlbum && !with_photo.contains(&c.content) {
            c.kind = ItemKind::Folder;
        }
    }
}

fn is_episode(rel: &RelPath) -> bool {
    let p = naming::parse_video(rel, &NamingContext::new(naming::LibraryKind::Mixed));
    p.extra_kind.is_none() && p.kind == NameKind::Episode
}

fn folder_is_episodic(roots: &[PathBuf], listing: &DirListing) -> bool {
    listing.files.iter().any(|f| {
        f.kind == naming::FileKind::Video
            && rel_path(roots, &listing.path, &f.name)
                .is_some_and(|rel| !naming::is_ignored_path(&rel) && is_episode(&rel))
    })
}

/// `VTS_<set>_<part>.VOB` -> (set, part). Part 0 is the set's menu; it is no title.
fn vts_vob(name: &str) -> Option<(u32, u32)> {
    let l = name.to_ascii_lowercase();
    let rest = l.strip_prefix("vts_")?.strip_suffix(".vob")?;
    let (set, part) = rest.split_once('_')?;
    if set.len() != 2 || part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((set.parse().ok()?, part.parse().ok()?))
}

/// The VOB file names of the main title set of a `VIDEO_TS` folder, in play order: the set with
/// the most bytes (the feature; menus and extras sets are smaller), ties to the lower number.
fn main_title_set(listing: &DirListing) -> Vec<String> {
    /// Bytes and `(part, name)` of one title set.
    type Set<'a> = (u64, Vec<(u32, &'a str)>);
    let mut sets: std::collections::BTreeMap<u32, Set<'_>> = std::collections::BTreeMap::new();
    for f in &listing.files {
        if let Some((set, part)) = vts_vob(&f.name).filter(|(_, p)| *p > 0) {
            let e = sets.entry(set).or_default();
            e.0 += f.size;
            e.1.push((part, f.name.as_str()));
        }
    }
    let best = sets
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.0.cmp(&a.0)));
    let Some((_, (_, mut parts))) = best else {
        return Vec::new();
    };
    parts.sort_unstable();
    parts.into_iter().map(|(_, n)| n.to_owned()).collect()
}

/// The feature of a `BDMV/STREAM` folder: the biggest `.m2ts` (ties to the lower name).
/// (Reason: reading the `.mpls` playlists is not cheap and most discs hold the
/// film in one stream; the biggest stream is Jellyfin's fallback too.)
fn main_stream(listing: &DirListing) -> Option<String> {
    listing
        .files
        .iter()
        .filter(|f| f.name.to_ascii_lowercase().ends_with(".m2ts"))
        .max_by(|a, b| a.size.cmp(&b.size).then(b.name.cmp(&a.name)))
        .map(|f| f.name.clone())
}

fn movie(b: &mut Builder, rel: &RelPath, mut lf: LeafFile, listing: &DirListing) {
    let p = naming::parse_video(rel, &NamingContext::new(naming::LibraryKind::Movies));
    if let Some(k) = p.extra_kind {
        let owner = owner_dir(&b.roots, &listing.path);
        b.extra(k, lf, listing, owner, None);
        return;
    }
    if p.title.trim().is_empty() {
        b.plan.unmatched += 1;
        return;
    }
    let year = p.year.map(i32::from);
    let ids: Vec<_> = p
        .provider_ids
        .iter()
        .filter_map(|(pr, v)| keys::map_provider(*pr).map(|x| (x, v.clone())))
        .collect();
    lf.part_no = p.part.or(lf.part_no);
    lf.version_label = p.version_label.clone().or(p.edition.clone());
    let logical = keys::movie_logical(&p.title, year, &ids);
    let legacy = keys::legacy_of(&logical, || keys::movie_logical(&p.title, year, &ids));
    let group = format!("{logical}|{}", listing.path.display());
    b.leaf(
        group,
        Leaf {
            kind: ItemKind::Movie,
            parent: None,
            content: keys::movie_content(&p.title, year, &ids),
            logical,
            legacy,
            title: p.title,
            year,
            numbers: None,
            confidence: confidence(p.confidence),
            provider_ids: ids,
            files: vec![lf],
            book: None,
            has_lyrics: false,
            cue: None,
        },
    );
}

/// Returns the file back when its number has to wait for the second pass.
/// A file's title without the name of the show in front, but only a whole one: "Darkness Falls" is
/// no "Dark".
fn own_title<'a>(title: &'a str, show: &str) -> &'a str {
    let edge = |c: char| matches!(c, '-' | '.' | '_' | ' ');
    let title = title.trim();
    let own = match title.strip_prefix(show) {
        Some(rest) if rest.starts_with(edge) && rest.contains(char::is_alphanumeric) => rest,
        _ => title,
    };
    own.trim_matches(edge)
}

/// A file without any number in a season folder (`Show/Season 1/Pilot.mkv`): an episode of that
/// season that has only its name.
fn named_only(
    rel: &RelPath,
    p: &naming::ParsedName,
    ctx: &NamingContext,
) -> Option<naming::ParsedName> {
    let comps = rel.components();
    let (_, dirs) = comps.split_last()?;
    let season = naming::parse_season_dir_in(dirs.last()?, ctx)?.number;
    // The folders name the show as they do for a file that has a number.
    let beside = RelPath::new(format!("{}/S{season}E1.mkv", dirs.join("/")));
    let show = naming::parse_video(&beside, ctx);
    let own = own_title(&p.title, &show.title);
    if show.title.trim().is_empty() || own.is_empty() || is_advert(comps.last()?) {
        return None;
    }
    Some(naming::ParsedName {
        season: Some(season),
        episode: None,
        episode_title: Some(own.to_owned()),
        confidence: naming::Confidence::Optimistic,
        ..show
    })
}

/// What a release puts beside its episodes: a clip named after a site, a sample.
fn is_advert(name: &str) -> bool {
    let stem = stem(name).to_lowercase();
    let site = |w: &str| {
        w.starts_with("www.")
            || w.rsplit_once('.').is_some_and(|(host, end)| {
                host.contains(char::is_alphabetic)
                    && matches!(
                        end,
                        "com"
                            | "net"
                            | "org"
                            | "to"
                            | "info"
                            | "me"
                            | "io"
                            | "tv"
                            | "cc"
                            | "ws"
                            | "xyz"
                    )
            })
    };
    // Dots between all words (`The.Return.To`) are a release name, not an address.
    let address = stem.starts_with("www.")
        || stem
            .split([' ', '_', '-', '[', ']', '(', ')'])
            .any(|w| w.matches('.').count() == 1 && site(w));
    address
        || stem
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "sample" | "rarbg" | "etrg" | "yts" | "eztv"))
}

fn episode(b: &mut Builder, rel: &RelPath, lf: LeafFile, listing: &DirListing) {
    let ctx = NamingContext::new(naming::LibraryKind::Shows);
    let mut p = naming::parse_video(rel, &ctx);
    if let Some(k) = p.extra_kind {
        let owner = owner_dir(&b.roots, &listing.path);
        let series = series_of(&b.roots, &listing.path);
        b.extra(k, lf, listing, owner, series);
        return;
    }
    if p.kind != NameKind::Episode
        && let Some(named) = named_only(rel, &p, &ctx)
    {
        p = named;
    }
    if p.kind != NameKind::Episode || p.title.trim().is_empty() {
        b.plan.unmatched += 1;
        return;
    }
    let year = p.year.map(i32::from);
    let ids: Vec<_> = p
        .provider_ids
        .iter()
        .filter_map(|(pr, v)| keys::map_provider(*pr).map(|x| (x, v.clone())))
        .collect();
    let series_content = keys::series_content(&p.title, year, &ids);
    // Daily shows have a date and no numbers: season = year, episode = month and day. A file with
    // only an absolute number inside a series folder is kept: season 1 and the number stand in
    // until the metadata job maps them. A file without a number (an OVA, one that has only its name)
    // has none here either: a made-up one would be looked up, and that is another episode.
    let mut has_number = true;
    let (season, episode, provisional) = match (p.season, p.episode, p.air_date) {
        (s, Some(e), _) => (s.unwrap_or(1), e, false),
        (Some(s), None, None) if p.abs_ep.is_none() => {
            has_number = false;
            (s, 0, false)
        }
        (s, None, Some(d)) => (
            s.unwrap_or(u32::from(d.year)),
            u32::from(d.month) * 100 + u32::from(d.day),
            false,
        ),
        // A 4-digit number that is a year (`Reihe - 2019`) is no episode.
        (None, None, None)
            if p.abs_ep.is_some_and(|a| !(1900..=2040).contains(&a))
                && rel.components().len() > 1 =>
        {
            (1, p.abs_ep.unwrap_or(1), true)
        }
        _ => {
            b.plan.unmatched += 1;
            return;
        }
    };
    let season_content = keys::season_key(&series_content, season);
    // One without a number is keyed by its file name.
    let name_key = keys::norm(stem(&lf.file.name));
    let ep_content = if provisional {
        format!("{series_content}:A{episode}")
    } else if !has_number {
        format!("{series_content}:S{season}:{name_key}")
    } else {
        keys::episode_key(&series_content, season, episode)
    };
    let series_logical = keys::series_logical(&p.title, year, &ids);
    let series_legacy = keys::legacy_of(&series_logical, || {
        keys::series_logical(&p.title, year, &ids)
    });
    let season_logical = format!("season:{season_content}");
    let season_legacy = keys::legacy_of(&season_logical, || {
        let sc = keys::series_content(&p.title, year, &ids);
        format!("season:{}", keys::season_key(&sc, season))
    });
    let ep_logical = if provisional {
        format!("episode:{series_content}:A{episode}")
    } else if !has_number {
        format!("episode:{series_content}:S{season}:{name_key}")
    } else {
        format!("episode:{series_content}:S{season}E{episode}")
    };
    let ep_legacy = keys::legacy_of(&ep_logical, || {
        let sc = keys::series_content(&p.title, year, &ids);
        if provisional {
            format!("episode:{sc}:A{episode}")
        } else if !has_number {
            format!("episode:{sc}:S{season}:{}", keys::norm(stem(&lf.file.name)))
        } else {
            format!("episode:{sc}:S{season}E{episode}")
        }
    });
    b.container(Container {
        kind: ItemKind::Series,
        logical: series_logical,
        legacy: series_legacy,
        content: series_content.clone(),
        title: p.title.clone(),
        year,
        numbers: None,
        parent: None,
        provider_ids: ids,
    });
    b.container(Container {
        kind: ItemKind::Season,
        logical: season_logical,
        legacy: season_legacy,
        content: season_content.clone(),
        title: if season == 0 {
            "Specials".to_owned()
        } else {
            format!("Season {season}")
        },
        year: None,
        numbers: Some(Numbers {
            season: Some(season),
            ..Numbers::default()
        }),
        parent: Some(series_content.clone()),
        provider_ids: Vec::new(),
    });
    let title = p
        .episode_title
        .as_deref()
        .map(clean_episode_title)
        .filter(|t| {
            !swiftly_naming::is_generic_episode_title(t)
                || t.trim().chars().any(|c| c.is_ascii_digit())
        })
        .unwrap_or_else(|| {
            if has_number {
                format!("Episode {episode}")
            } else {
                own_title(stem(&lf.file.name), &p.title).to_owned()
            }
        });
    b.leaf(
        ep_content.clone(),
        Leaf {
            kind: ItemKind::Episode,
            parent: Some(season_content),
            logical: ep_logical,
            legacy: ep_legacy,
            content: ep_content,
            title,
            year: None,
            numbers: Some(Numbers {
                season: Some(season),
                episode: has_number.then_some(episode),
                end_episode: p.ep_end,
                abs_episode: p.abs_ep.or(provisional.then_some(episode)),
                abs_provisional: provisional,
                air_date: p.air_date.map(air_date_ms),
                ..Numbers::default()
            }),
            confidence: confidence(p.confidence),
            provider_ids: Vec::new(),
            files: vec![lf],
            book: None,
            has_lyrics: false,
            cue: None,
        },
    );
}

fn video(b: &mut Builder, rel: &RelPath, lf: LeafFile) {
    let p = naming::parse_video(rel, &NamingContext::new(naming::LibraryKind::Mixed));
    if p.extra_kind.is_some() {
        b.plan.extras += 1;
        return;
    }
    let title = if p.title.trim().is_empty() {
        stem(&lf.file.name).to_owned()
    } else {
        p.title.clone()
    };
    let content = format!("name:video:{}:{}", keys::norm(&title), lf.file.size);
    let logical = format!("video:{}", keys::norm(&title));
    let legacy = keys::legacy_of(&logical, || format!("video:{}", keys::norm(&title)));
    b.leaf(
        content.clone(),
        Leaf {
            kind: ItemKind::Video,
            parent: None,
            logical,
            legacy,
            content,
            title,
            year: p.year.map(i32::from),
            numbers: None,
            confidence: confidence(p.confidence),
            provider_ids: Vec::new(),
            files: vec![lf],
            book: None,
            has_lyrics: false,
            cue: None,
        },
    );
}

/// Jellyfin's PhotoResolver: pictures that are artwork (folder, poster ...) or belong to a
/// video next to them (its thumbnail) are no photos.
fn photo_name_ok(stem: &str, listing: &DirListing) -> bool {
    const ART: [&str; 9] = [
        "folder",
        "thumb",
        "landscape",
        "fanart",
        "backdrop",
        "poster",
        "cover",
        "logo",
        "default",
    ];
    let l = stem.to_lowercase();
    if ART.iter().any(|a| l.starts_with(a)) {
        return false;
    }
    !listing.files.iter().any(|f| {
        matches!(
            f.kind,
            naming::FileKind::Video | naming::FileKind::MaybeVideo
        ) && l.starts_with(&stem_of(&f.name).to_lowercase())
    })
}

fn stem_of(name: &str) -> &str {
    stem(name)
}

/// A photo library: every folder below the root is a `PhotoAlbum` (nested like the disk), an
/// image is a `Photo`, a video is a `Video` titled by its file name (never looked up online).
fn photos(b: &mut Builder, rel: &RelPath, lf: LeafFile, listing: &DirListing) {
    let mut parent: Option<String> = None;
    let mut path = String::new();
    let mut legacy_path = String::new();
    let root = b
        .roots
        .iter()
        .filter(|r| lf.dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())
        .cloned();
    let below = root
        .as_ref()
        .and_then(|r| lf.dir.strip_prefix(r).ok())
        .map(Path::to_path_buf)
        .unwrap_or_default();
    for c in below.components() {
        let name = c.as_os_str().to_string_lossy().into_owned();
        path.push('/');
        path.push_str(&keys::norm(&name));
        legacy_path.push('/');
        legacy_path.push_str(&keys::legacy(|| keys::norm(&name)));
        let content = format!("photoalbum:{path}");
        let legacy = Some(format!("photoalbum:{legacy_path}")).filter(|l| *l != content);
        b.container(Container {
            kind: ItemKind::PhotoAlbum,
            logical: content.clone(),
            legacy,
            content: content.clone(),
            title: name,
            year: None,
            numbers: None,
            parent: parent.take(),
            provider_ids: Vec::new(),
        });
        parent = Some(content);
    }
    let title = stem(&lf.file.name).to_owned();
    if lf.file.kind == naming::FileKind::Image && !photo_name_ok(&title, listing) {
        return;
    }
    let (kind, tag) = if lf.file.kind == naming::FileKind::Image {
        (ItemKind::Photo, "photo")
    } else {
        (ItemKind::Video, "video")
    };
    let _ = rel;
    // The whole file name: IMG_1.HEIC and IMG_1.JPG stay two photos.
    let content = format!("{tag}:{path}/{}", keys::norm(&lf.file.name));
    let legacy = Some(format!(
        "{tag}:{legacy_path}/{}",
        keys::legacy(|| keys::norm(&lf.file.name))
    ))
    .filter(|l| *l != content);
    b.leaf(
        content.clone(),
        Leaf {
            kind,
            parent,
            logical: content.clone(),
            legacy,
            content,
            title,
            year: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: Vec::new(),
            files: vec![lf],
            book: None,
            has_lyrics: false,
            cue: None,
        },
    );
}

/// The album artist of a compilation that carries none (Jellyfin and Plex say the same).
const VARIOUS_ARTISTS: &str = "Various Artists";
const UNKNOWN_ARTIST: &str = "Unknown Artist";

fn album_norm(t: &engine_domain::MusicTags) -> String {
    keys::norm(t.album.as_deref().unwrap_or(""))
}

/// The `(folder, album)` pairs that are compilations without an album artist: a track of the
/// album has the compilation flag, or its tracks name two or more different primary artists (the first name before feat., ft., with, `;`, `&`, `,`, `x`). Albums with
/// an album artist tag on every track are never touched.
fn various_albums(
    listings: &[&DirListing],
    tags: &std::collections::HashMap<(PathBuf, String), engine_domain::MusicTags>,
) -> HashSet<(PathBuf, String)> {
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
    let mut flagged: HashSet<(PathBuf, String)> = HashSet::new();
    let mut artists: HashMap<(PathBuf, String), HashSet<String>> = HashMap::new();
    for l in listings {
        for f in &l.files {
            let Some(t) = tags.get(&(l.path.clone(), f.name.clone())) else {
                continue;
            };
            if !blank(&t.album_artist) {
                continue;
            }
            let key = (l.path.clone(), album_norm(t));
            if t.compilation {
                flagged.insert(key.clone());
            }
            // The primary artist only: "A feat. B" on an album by A is still A.
            if let Some(a) = t.artist.as_deref().and_then(swiftly_naming::primary_artist) {
                artists.entry(key).or_default().insert(keys::norm(&a));
            }
        }
    }
    let mut out: HashSet<_> = artists
        .into_iter()
        .filter(|(_, a)| a.len() >= 2)
        .map(|(k, _)| k)
        .collect();
    out.extend(flagged);
    out
}

/// What one audio file is called: embedded tags first, the folder and file names for what a tag
/// leaves out. `sheet` is the cue sheet that cuts it: it knows the album.
fn named(
    rel: &RelPath,
    tags: Option<&engine_domain::MusicTags>,
    sheet: Option<&engine_media::cue::Cue>,
    various: bool,
) -> (naming::MusicName, Filed) {
    let mut m = naming::parse_music(rel);
    let clean = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
    let mut id = None;
    if let Some(t) = tags {
        // No album artist on a compilation: one album by "Various Artists", the track artist stays.
        let fallback = if various && clean(&t.album_artist).is_none() {
            Some(VARIOUS_ARTISTS.to_owned())
        } else {
            clean(&t.artist)
        };
        m.artist = clean(&t.album_artist).or(fallback).or(m.artist);
        m.album = clean(&t.album).or(m.album);
        m.album_year = t.year.or(m.album_year);
        m.disc = t.disc.or(m.disc);
        m.track = t.track.or(m.track);
        if let Some(title) = clean(&t.title) {
            m.title = title;
        }
        id = artists::artist_id(t, various);
    }
    if let Some(c) = sheet {
        // The tags of the one big file are the fallback. Their id is that of their artist.
        if let Some(by) = &c.performer {
            let same = |a: &String| keys::norm(a) == keys::norm(by);
            id = id.filter(|_| m.artist.as_ref().is_some_and(same));
            m.artist = Some(by.clone());
        }
        m.album = c.title.clone().or(m.album);
        m.album_year = c.year.or(m.album_year);
    }
    let or = |s: &Option<String>, none: &str| clean(s).unwrap_or_else(|| none.to_owned());
    let filed = Filed {
        artist: or(&m.artist, UNKNOWN_ARTIST),
        album: or(&m.album, "Unknown Album"),
        id,
    };
    (m, filed)
}

/// Albums group by the album artist (a compilation stays one album), tracks by disc and number.
#[allow(clippy::too_many_arguments)]
fn music(
    b: &mut Builder,
    rel: &RelPath,
    lf: LeafFile,
    tags: Option<&engine_domain::MusicTags>,
    (mut m, filed): (naming::MusicName, &Filed),
    who: &Who,
    sidecar: bool,
    cue: Option<&CueTrackPlan>,
) {
    let has_lyrics = cue.is_none()
        && (sidecar
            || tags
                .and_then(|t| t.lyrics.as_deref())
                .is_some_and(|l| !l.trim().is_empty()));
    if let Some(c) = cue {
        m.disc = Some(m.disc.unwrap_or(1));
        m.track = Some(c.number);
        m.title = c.title.clone();
    }
    let album = filed.album.clone();
    let title = if m.title.trim().is_empty() {
        stem(&lf.file.name).to_owned()
    } else {
        m.title.clone()
    };
    let artist_content = keys::artist_key(&who.part);
    let album_content = keys::album_key(&who.part, &album);
    // The same artist as an engine before NFC names wrote them.
    let apart = who.part.strip_prefix(&keys::norm(&filed.artist));
    // Filed under the name as somebody else writes it: that key is none of an older engine.
    let old = || match apart {
        Some(a) => format!("{}{a}", keys::norm(&filed.artist)),
        None => who.part.clone(),
    };
    let artist_logical = format!("artist:{}", who.part);
    let artist_legacy = keys::legacy_of(&artist_logical, || format!("artist:{}", old()));
    let album_logical = format!("album:{}:{}", who.part, keys::norm(&album));
    let album_legacy = keys::legacy_of(&album_logical, || {
        format!("album:{}:{}", old(), keys::norm(&album))
    });
    b.container(Container {
        kind: ItemKind::Artist,
        logical: artist_logical,
        legacy: artist_legacy,
        content: artist_content.clone(),
        title: who.title.clone(),
        year: None,
        numbers: None,
        parent: None,
        provider_ids: who
            .id
            .clone()
            .map(|id| (Provider::MusicBrainzArtist, id))
            .into_iter()
            .collect(),
    });
    b.container(Container {
        kind: ItemKind::Album,
        logical: album_logical,
        legacy: album_legacy,
        content: album_content.clone(),
        title: album.clone(),
        year: m.album_year.map(i32::from),
        numbers: None,
        parent: Some(artist_content),
        provider_ids: tags
            .into_iter()
            .flat_map(|t| {
                [
                    (Provider::MusicBrainzAlbum, t.mb_album_id.clone()),
                    (
                        Provider::MusicBrainzAlbumArtist,
                        t.mb_album_artist_id.clone(),
                    ),
                    (
                        Provider::MusicBrainzReleaseGroup,
                        t.mb_release_group_id.clone(),
                    ),
                ]
            })
            .filter_map(|(p, id)| id.map(|id| (p, id)))
            .collect(),
    });
    let disc = m.disc.unwrap_or(1);
    let no = m.track.unwrap_or(0);
    let mut content = keys::track_key(&album_content, disc, no, &title);
    // One file is one track: a second file with the same disc, number and title (a copy, a
    // lossless twin) is its own track with a key of its own, never a second version of the first.
    let twin = b.has_leaf(&content).then(|| {
        let own = keys::norm(rel.as_str());
        // Paths that differ in signs only have the same words.
        let mut names = std::iter::once(own.clone()).chain((2..).map(|n| format!("{own}:{n}")));
        let free = names.find(|n| !b.has_leaf(&format!("{content}:{n}")));
        free.unwrap_or(own)
    });
    if let Some(own) = &twin {
        content = format!("{content}:{own}");
    }
    let track_legacy = keys::legacy_of(&format!("track:{content}"), || {
        let album = keys::album_key(&old(), &album);
        let mut c = keys::track_key(&album, disc, no, &title);
        if let Some(own) = &twin {
            c = format!("{c}:{own}");
        }
        format!("track:{c}")
    });
    b.leaf(
        content.clone(),
        Leaf {
            kind: ItemKind::Track,
            parent: Some(album_content),
            logical: format!("track:{content}"),
            legacy: track_legacy,
            content,
            title,
            year: None,
            numbers: Some(Numbers {
                season: Some(disc),
                episode: Some(no),
                ..Numbers::default()
            }),
            confidence: Confidence::Optimistic,
            provider_ids: tags
                .into_iter()
                .flat_map(|t| {
                    [
                        (Provider::MusicBrainzArtist, t.mb_artist_id.clone()),
                        (Provider::MusicBrainzTrack, t.mb_track_id.clone()),
                        (Provider::MusicBrainzRecording, t.mb_recording_id.clone()),
                    ]
                })
                .filter_map(|(p, id)| id.map(|id| (p, id)))
                .collect(),
            files: if cue.is_none_or(|c| c.first) {
                vec![lf]
            } else {
                Vec::new()
            },
            book: None,
            has_lyrics,
            cue: cue.map(|c| CueLeaf {
                anchor: c.anchor.clone(),
                offset_ms: c.offset_ms,
                duration_ms: c.duration_ms,
            }),
        },
    );
}

/// What a cue sheet says about one track of an album file.
struct CueTrackPlan {
    number: u32,
    title: String,
    offset_ms: i64,
    duration_ms: Option<i64>,
    /// The first slice owns the file row.
    first: bool,
    /// `content` key of the first slice's leaf.
    anchor: String,
}

/// The sheet in the folder that describes `audio` (the first by name) and its slices.
fn cue_slices(
    cues: &CueInput,
    listing: &DirListing,
    audio: &str,
) -> Option<(engine_media::cue::Cue, Vec<engine_media::cue::CueSlice>)> {
    let total = cues
        .durations
        .get(&(listing.path.clone(), audio.to_owned()))
        .copied();
    let mut sheets: Vec<&WalkFile> = listing
        .files
        .iter()
        .filter(|f| {
            f.name
                .rsplit_once('.')
                .is_some_and(|(_, e)| e.eq_ignore_ascii_case("cue"))
        })
        .collect();
    sheets.sort_by(|a, b| a.name.cmp(&b.name));
    sheets.into_iter().find_map(|f| {
        let cue = cues.sheets.get(&(listing.path.clone(), f.name.clone()))?;
        let slices = cue.slices_for(audio, stem(&f.name), total)?;
        Some((cue.clone(), slices))
    })
}

/// One audio file with a cue sheet: one track per slice. The first slice's leaf owns the file.
fn music_cue(
    b: &mut Builder,
    rel: &RelPath,
    lf: LeafFile,
    tags: Option<&engine_domain::MusicTags>,
    (m, filed): (naming::MusicName, &Filed),
    who: &Who,
    slices: Vec<engine_media::cue::CueSlice>,
) {
    // The content key of the first slice is the anchor: it needs the album key, so it is built
    // the same way `music` builds it (see below); `music` is told the anchor after the first call.
    let mut anchor = String::new();
    for (i, sl) in slices.iter().enumerate() {
        let plan = CueTrackPlan {
            number: sl.number,
            title: sl
                .title
                .clone()
                .unwrap_or_else(|| format!("Track {:02}", sl.number)),
            offset_ms: sl.offset_ms,
            duration_ms: sl.duration_ms,
            first: i == 0,
            anchor: anchor.clone(),
        };
        let before = b.plan.leaves.len();
        let one = LeafFile {
            dir: lf.dir.clone(),
            file: lf.file.clone(),
            part_no: lf.part_no,
            version_label: lf.version_label.clone(),
        };
        let name = (m.clone(), filed);
        music(b, rel, one, tags, name, who, false, Some(&plan));
        if i == 0
            && let Some(l) = b.plan.leaves.get_mut(before)
        {
            anchor = l.content.clone();
            if let Some(c) = l.cue.as_mut() {
                c.anchor = anchor.clone();
            }
        }
    }
}

/// Whether a lyric sidecar for `audio` is in the folder listing: `<stem>.lrc`, `.elrc` or `.txt`,
/// any case of the extension, the stem compared as is (the walk lists them for music libraries).
fn has_lyric_sidecar(audio: &str, files: &[WalkFile]) -> bool {
    let want = stem(audio);
    files.iter().any(|o| {
        matches!(o.kind, naming::FileKind::Lyrics | naming::FileKind::Other)
            && o.name.rsplit_once('.').is_some_and(|(s, ext)| {
                s == want
                    && (ext.eq_ignore_ascii_case("lrc")
                        || ext.eq_ignore_ascii_case("elrc")
                        || ext.eq_ignore_ascii_case("txt"))
            })
    })
}

/// The title part of an episode name without what release names leave behind: a trailing group
/// tag (`C Alert -TSCC`, `-ETHEL`) and stray separators. Empty when nothing readable is left.
fn clean_episode_title(raw: &str) -> String {
    let raw = raw.trim();
    if raw.starts_with('-') && !raw.contains(char::is_whitespace) {
        return String::new(); // only a group tag was left
    }
    let mut t = raw.trim_matches(['-', '.', '_', ' ']).to_owned();
    // ` -GROUP`: a hyphen after a space and glued to the last word; "Spider-Man" and "A - B" stay.
    if let Some(i) = t.rfind(" -")
        && !t[i + 2..].is_empty()
        && !t[i + 2..].contains(char::is_whitespace)
    {
        t.truncate(i);
    }
    let t = t.trim_matches(['-', '.', '_', ' ']);
    if t.chars().any(char::is_alphanumeric) {
        t.to_owned()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn air_dates_convert() {
        let d = naming::AirDate {
            year: 1970,
            month: 1,
            day: 2,
        };
        assert_eq!(air_date_ms(d), 86_400_000);
        let d = naming::AirDate {
            year: 2000,
            month: 3,
            day: 1,
        };
        assert_eq!(air_date_ms(d), 951_868_800_000);
    }

    /// The stored title for a real NAS file name (the scanner's parse plus the cleanup).
    fn title_of(path: &str) -> String {
        let p = naming::parse_video(
            &RelPath::new(path),
            &NamingContext::new(naming::LibraryKind::Shows),
        );
        p.episode_title
            .as_deref()
            .map(clean_episode_title)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Episode".to_owned())
    }

    #[test]
    fn episode_titles_from_real_nas_names() {
        let t = title_of;
        assert_eq!(
            t("Adults (2025)/Season 02/Adults (2025) - S02E07 - C Alert [WEBDL-1080p]-TSCC.mkv"),
            "C Alert"
        );
        assert_eq!(
            t(
                "Adults (2025)/Adults.2025.S02E02.Fake.ID.1080p.DSNP.WEB-DL.DD+5.1.H.264-playWEB.mkv"
            ),
            "Fake ID"
        );
        assert_eq!(
            t(
                "Adults (2025)/Adults.2025.S02E01.The.Scrub.1080p.DSNP.WEB-DL.DD+5.1.H.264-playWEB.mkv"
            ),
            "The Scrub"
        );
        // no title in the name: the Episode N fallback, never the group tag
        assert_eq!(
            t("Adults (2025)/Adults.2025.S02E03.1080p.WEB.h264-ETHEL.mkv"),
            "Episode"
        );
        assert_eq!(
            t("FROM/From.S04E01.German.AC3.1080p.Web.h265-SM1.mp4"),
            "Episode"
        );
        // the release group stays out after the bracket block too, also behind a generic title
        assert_eq!(
            t(
                "Who Steals My Show! (2021)/Season 12/Who Steals My Show! (2021) - S12E01 - Episode 1 [WEBDL-1080p]-TVNATiON.mkv"
            ),
            "Episode 1"
        );
        assert_eq!(
            t(
                "The Battle for the Money/Season 05/The Battle for the Money (2016) - S05E02 - Pati Valpati Max Giesinger und Michael Mittermeier wollen heute All-in gehen [WEBDL-1080p]-TVNATiON.mkv"
            ),
            "Pati Valpati Max Giesinger und Michael Mittermeier wollen heute All-in gehen"
        );
        assert_eq!(clean_episode_title("Episode 1 -TVNATiON"), "Episode 1");
        assert_eq!(clean_episode_title("Spider-Man"), "Spider-Man");
        assert_eq!(clean_episode_title("A - B"), "A - B");
        assert_eq!(clean_episode_title("1-13 AM -TSCC"), "1-13 AM");
    }
}
