//! Automatic libraries under /media (ZC-39, 41..43): every top folder is a library, its type
//! guessed from the name, else from what is inside.

use std::path::{Path, PathBuf};

use engine_domain::LibraryKind;
use swiftly_naming::{FileKind, NameKind, NamingContext, RelPath};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySpec {
    pub name: String,
    pub root: PathBuf,
    pub kind: LibraryKind,
}

pub fn kind_from_name(name: &str) -> Option<LibraryKind> {
    LibraryKind::from_name(name)
}

/// The kind of a top folder: its name decides, else what is inside; `None` when neither says
/// anything yet. A name with "book" in it is believed only while films or episodes are not most of
/// what is inside: "Comic Book Movies" is a folder of films.
pub fn kind_of_folder(name: &str, root: &Path) -> Option<LibraryKind> {
    let Some(kind) = kind_from_name(name) else {
        return sniff_found(root);
    };
    if adds_itself(kind) {
        return Some(kind);
    }
    let found = count(root);
    if found.video > found.audio + found.book_files {
        return found.kind();
    }
    Some(kind)
}

/// Whether a folder of this kind becomes a library by itself. Books and photos do not: Swiftly is
/// films, series, Live TV and music.
pub fn adds_itself(kind: LibraryKind) -> bool {
    !matches!(kind, LibraryKind::Books | LibraryKind::Photos)
}

fn parse_kind(s: &str) -> Option<LibraryKind> {
    match s.trim().to_lowercase().as_str() {
        "movies" | "movie" | "filme" => Some(LibraryKind::Movies),
        "shows" | "show" | "tv" | "series" | "serien" => Some(LibraryKind::Shows),
        "music" | "musik" => Some(LibraryKind::Music),
        "books" | "book" | "bücher" | "buecher" | "audiobooks" | "audiobook" => {
            Some(LibraryKind::Books)
        }
        "videos" | "video" => Some(LibraryKind::Videos),
        "photos" | "fotos" | "homevideos" => Some(LibraryKind::Photos),
        "mixed" | "gemischt" => Some(LibraryKind::Mixed),
        _ => None,
    }
}

/// A handful of folders of the other kind among many (a few film folders next to hundreds of
/// episodes) still make the library mixed: counted in videos they would drown, and their movies
/// would never be found. One stray folder alone does not.
fn few_folders_of_other_kind(show_dirs: u32, movie_dirs: u32) -> bool {
    let small = show_dirs.min(movie_dirs);
    small >= 2 && small * 10 >= show_dirs + movie_dirs
}

/// Clear book signals (an m4b audiobook is counted separately, it is audio by extension).
const BOOK_EXTS: &[&str] = &["epub", "pdf", "mobi", "azw", "azw3"];

/// Looks at up to 600 files, five levels deep, and decides per folder: a folder with an
/// episode-named file (or inside a season folder) is a show folder, any other folder with videos
/// holds movies. Audio only is music; both kinds present (the smaller one at least a fifth of
/// the videos) is mixed; otherwise the bigger kind wins. More book files (epub, pdf, mobi, azw,
/// m4b) than videos and other audio together is books (a pdf booklet in an album is not enough).
pub fn sniff(root: &Path) -> LibraryKind {
    sniff_found(root).unwrap_or(LibraryKind::Movies)
}

/// Like [`sniff`], but `None` when the folder holds no video, audio or book file yet (an empty or
/// half-copied folder must not be typed by the "movies" fallback).
pub fn sniff_found(root: &Path) -> Option<LibraryKind> {
    count(root).kind()
}

/// What [`sniff`] found in a folder.
#[derive(Default)]
struct Found {
    video: u32,
    /// Without m4b files: those are in `book_files`.
    audio: u32,
    show_videos: u32,
    /// epub/pdf/mobi/azw/azw3 and m4b files.
    book_files: u32,
    show_dirs: u32,
    movie_dirs: u32,
}

fn count(root: &Path) -> Found {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: u32 = 600;
    let mut found = Found::default();
    let mut seen = 0u32;
    let mut level: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    'outer: for depth in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for (dir, rel_dir) in &level {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let (mut dir_videos, mut dir_episodes) = (0u32, 0u32);
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if depth + 1 < MAX_DEPTH {
                        next.push((e.path(), format!("{rel_dir}{name}/")));
                    }
                    continue;
                }
                seen += 1;
                if seen > MAX_FILES {
                    break 'outer;
                }
                let ext = Path::new(&name)
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("");
                match swiftly_naming::extension_kind(ext) {
                    FileKind::Video => {
                        dir_videos += 1;
                        let parsed = swiftly_naming::parse_video(
                            &RelPath::new(format!("{rel_dir}{name}")),
                            &NamingContext::new(swiftly_naming::LibraryKind::Mixed),
                        );
                        if parsed.extra_kind.is_none() && parsed.kind == NameKind::Episode {
                            dir_episodes += 1;
                        }
                    }
                    FileKind::Audio if ext.eq_ignore_ascii_case("m4b") => found.book_files += 1,
                    FileKind::Audio => found.audio += 1,
                    _ if BOOK_EXTS.iter().any(|b| ext.eq_ignore_ascii_case(b)) => {
                        found.book_files += 1
                    }
                    _ => {}
                }
            }
            found.video += dir_videos;
            if dir_episodes > 0 {
                found.show_videos += dir_videos;
                found.show_dirs += 1;
            } else if dir_videos > 0 {
                found.movie_dirs += 1;
            }
        }
        level = next;
    }
    found
}

impl Found {
    fn kind(&self) -> Option<LibraryKind> {
        let movie_videos = self.video - self.show_videos;
        if self.video == 0 && self.audio == 0 && self.book_files == 0 {
            return None;
        }
        Some(
            if self.book_files > 0 && self.book_files > self.video + self.audio {
                LibraryKind::Books
            } else if self.video == 0 && self.audio > 0 {
                LibraryKind::Music
            } else if self.show_videos > 0
                && movie_videos > 0
                && (self.show_videos.min(movie_videos) * 5 >= self.video
                    || few_folders_of_other_kind(self.show_dirs, self.movie_dirs))
            {
                LibraryKind::Mixed
            } else if self.show_videos > movie_videos {
                LibraryKind::Shows
            } else {
                LibraryKind::Movies
            },
        )
    }
}

/// Every top folder of `media` (hidden and non-folders skipped). With no folders but files at
/// the top, the media folder itself is one library.
pub fn detect(media: &Path) -> Vec<LibrarySpec> {
    let dirs = top_folders(media);
    if dirs.is_empty() {
        let has_files = std::fs::read_dir(media)
            .map(|r| r.flatten().any(|e| e.path().is_file()))
            .unwrap_or(false);
        return if has_files {
            vec![LibrarySpec {
                name: "Media".into(),
                root: media.to_path_buf(),
                kind: sniff(media),
            }]
        } else {
            Vec::new()
        };
    }
    dirs.into_iter()
        .map(|(name, root)| {
            let kind = kind_of_folder(&name, &root).unwrap_or(LibraryKind::Movies);
            LibrarySpec { name, root, kind }
        })
        .collect()
}

/// The top folders of `media` by name, hidden ones and symlinks skipped (one `read_dir`).
pub fn top_folders(media: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(media) else {
        return Vec::new();
    };
    // `symlink_metadata`: a symlinked top folder is never a library (SEC-25).
    let mut dirs: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    dirs.sort();
    dirs
}

/// Folders no library may be, be inside or contain (SEC-25).
const FORBIDDEN: &[&str] = &["/", "/config", "/cache", "/proc", "/sys", "/dev"];

/// The resolved root of a library, or why it is refused: it must be absolute and must not be,
/// contain or lie inside `/`, `/proc`, `/sys`, `/dev`, `/config`, `/cache` or the configured
/// config and cache folders.
pub fn check_root(root: &Path, extra: &[&Path]) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err("the folder must be an absolute path".into());
    }
    let resolved = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let forbidden: Vec<PathBuf> = FORBIDDEN
        .iter()
        .map(PathBuf::from)
        .chain(extra.iter().map(|p| p.to_path_buf()))
        .flat_map(|p| {
            let c = std::fs::canonicalize(&p).ok();
            std::iter::once(p).chain(c)
        })
        .collect();
    for candidate in [root, resolved.as_path()] {
        for f in &forbidden {
            let is_root_dir = f == Path::new("/");
            if candidate == f
                || candidate.starts_with(f) && !is_root_dir
                || f.starts_with(candidate)
            {
                return Err(format!("{} is a system or engine folder", f.display()));
            }
        }
    }
    Ok(resolved)
}

/// `Name=path:type,Name2=path2` (the type is optional and sniffed when missing).
pub fn parse_override(text: &str) -> Result<Vec<LibrarySpec>, String> {
    let mut out = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, rest) = part.split_once('=').ok_or_else(|| {
            format!("SWIFTLY_LIBRARIES: \"{part}\" needs the form Name=/path:type")
        })?;
        let (path, kind) = match rest.rsplit_once(':') {
            Some((p, k)) if parse_kind(k).is_some() => (p, parse_kind(k)),
            _ => (rest, None),
        };
        let root = PathBuf::from(path.trim());
        let kind = kind.unwrap_or_else(|| sniff(&root));
        out.push(LibrarySpec {
            name: name.trim().to_owned(),
            root,
            kind,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dangerous_roots_are_refused() {
        let cfg = Path::new("/srv/engine-config");
        for bad in [
            "/",
            "/proc",
            "/proc/1",
            "/sys/kernel",
            "/dev",
            "/config",
            "/config/backups",
            "/cache/x",
            "/srv/engine-config/sub",
            "/srv",
        ] {
            assert!(
                check_root(Path::new(bad), &[cfg]).is_err(),
                "{bad} was accepted"
            );
        }
        assert!(check_root(Path::new("relative/dir"), &[]).is_err());
        assert!(check_root(Path::new("/media/Filme"), &[cfg]).is_ok());
        assert!(check_root(Path::new("/volume1/Media"), &[cfg]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_roots_and_folders_are_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("media/Real")).unwrap();
        std::os::unix::fs::symlink("/", d.path().join("media/Link")).unwrap();
        let specs = detect(&d.path().join("media"));
        assert_eq!(
            specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["Real"]
        );
        // a root that resolves to `/` through a symlink is refused too
        let link = d.path().join("rootlink");
        std::os::unix::fs::symlink("/", &link).unwrap();
        assert!(check_root(&link, &[]).is_err());
    }

    #[test]
    fn names_decide_first() {
        assert_eq!(kind_from_name("Filme"), Some(LibraryKind::Movies));
        assert_eq!(kind_from_name("Serien"), Some(LibraryKind::Shows));
        assert_eq!(kind_from_name("TV"), Some(LibraryKind::Shows));
        assert_eq!(kind_from_name("Musik"), Some(LibraryKind::Music));
        assert_eq!(kind_from_name("Stuff"), None);
    }

    #[test]
    fn book_names_win_before_music() {
        for n in [
            "Audiobooks",
            "Hörbücher",
            "Hoerbuecher",
            "Bücher",
            "Buecher",
            "Books",
            "eBooks",
            "E-Books",
            "Hörbuch",
            "Livres",
            "Libros",
        ] {
            assert_eq!(kind_from_name(n), Some(LibraryKind::Books), "{n}");
        }
        assert_eq!(kind_from_name("Audio"), Some(LibraryKind::Music));
        assert_eq!(parse_kind("Bücher"), Some(LibraryKind::Books));
        assert_eq!(parse_kind("audiobooks"), Some(LibraryKind::Books));
        let v = parse_override("B=/media/b:books").unwrap();
        assert_eq!(v[0].kind, LibraryKind::Books);
    }

    #[test]
    fn a_book_in_the_name_of_a_film_folder_makes_no_bookshelf() {
        let d = tempfile::tempdir().unwrap();
        let put = |rel: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        };
        put("Comic Book Movies/Alpha (2020)/Alpha (2020).mkv");
        put("Comic Book Movies/Alpha (2020)/Artwork.pdf");
        put("Comic Book Movies/Beta (2021)/Beta (2021).mkv");
        put("Buchserien/Show/Season 1/Show S01E01.mkv");
        // One clip next to audiobooks changes nothing, nor does an empty folder.
        put("Audiobooks/Author/01.mp3");
        put("Audiobooks/Author/02.mp3");
        put("Audiobooks/Author/Interview.mp4");
        std::fs::create_dir_all(d.path().join("Books")).unwrap();
        let specs = detect(d.path());
        let kind = |n: &str| specs.iter().find(|s| s.name == n).unwrap().kind;
        assert_eq!(kind("Comic Book Movies"), LibraryKind::Movies);
        assert_eq!(kind("Buchserien"), LibraryKind::Shows);
        assert_eq!(kind("Audiobooks"), LibraryKind::Books);
        assert_eq!(kind("Books"), LibraryKind::Books);
    }

    #[test]
    fn sniff_finds_books_only_on_clear_signals() {
        let d = tempfile::tempdir().unwrap();
        let put = |rel: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        };
        put("b1/Autor/Buch.epub");
        put("b1/Autor/Anderes.PDF");
        put("b2/Roman/Roman.m4b");
        put("m/Album/01.flac");
        put("m/Album/02.flac");
        put("m/Album/booklet.pdf");
        put("a/Album/01.mp3");
        put("a/Album/02.mp3");
        assert_eq!(sniff(&d.path().join("b1")), LibraryKind::Books);
        assert_eq!(sniff(&d.path().join("b2")), LibraryKind::Books);
        assert_eq!(sniff(&d.path().join("m")), LibraryKind::Music);
        assert_eq!(sniff(&d.path().join("a")), LibraryKind::Music);
        // unnamed top folders are sniffed by detect()
        let specs = detect(d.path());
        let kind = |n: &str| specs.iter().find(|s| s.name == n).unwrap().kind;
        assert_eq!(kind("b1"), LibraryKind::Books);
        assert_eq!(kind("m"), LibraryKind::Music);
    }

    #[test]
    fn override_parses_with_and_without_type() {
        let v = parse_override("Filme=/media/f:movies, Serien=/media/s:shows").unwrap_or_default();
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].kind, LibraryKind::Shows);
        assert_eq!(v[0].root, PathBuf::from("/media/f"));
        assert!(parse_override("nonsense").is_err());
    }

    #[test]
    fn detect_skips_hidden_and_sniffs() {
        let d = std::env::temp_dir().join(format!("engine-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["Movies", "Kram", ".hidden", "Kram/Show"] {
            std::fs::create_dir_all(d.join(sub)).ok();
        }
        std::fs::write(d.join("Kram/Show/Show S01E01.mkv"), b"x").ok();
        std::fs::write(d.join("Kram/Show/Show S01E02.mkv"), b"x").ok();
        let specs = detect(&d);
        let names: Vec<_> = specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Kram", "Movies"]);
        assert_eq!(specs[0].kind, LibraryKind::Shows);
        assert_eq!(specs[1].kind, LibraryKind::Movies);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn folder_with_movies_and_shows_is_mixed() {
        let d = tempfile::tempdir().unwrap();
        let put = |rel: &str| {
            let p = d.path().join("media/Test").join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        };
        put("Gemischt/Movies/Heat (1995)/Heat (1995).mkv");
        put("Gemischt/Shows/Dark/Season 1/Dark - S01E01.mkv");
        put("Gemischt/Shows/Dark/Season 1/Dark - S01E02.mkv");
        put("Videothek/Alien (1979)/Alien (1979).mkv");
        put("Serienabend/Lost (2004)/Lost (2004) S01E01.mkv");
        let specs = detect(&d.path().join("media"));
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].kind, LibraryKind::Mixed);
        // a movie folder with one stray episode stays movies
        let m = d.path().join("m");
        for i in 0..8 {
            std::fs::create_dir_all(m.join(format!("Film {i} (200{i})"))).unwrap();
            std::fs::write(
                m.join(format!("Film {i} (200{i})/Film {i} (200{i}).mkv")),
                b"x",
            )
            .unwrap();
        }
        std::fs::write(m.join("Stray S01E01.mkv"), b"x").unwrap();
        assert_eq!(sniff(&m), LibraryKind::Movies);
    }
}
