//! Is the file a service names the very one the library has? Both know the title by its number, the file by its name and size. In
//! containers they see it under different roots: that `/movies` there is `/media/movies` here has to be proven, never guessed.
//! Reads only. The rule is in docs/API.md, "Which file is it".

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::disk::OnDisk;
use super::judge::{Row, Service, ends_with, only_one};
use crate::arr::{ArrApi, ArrError, DiskRow, Home, Lying, RootFolder};
use crate::lidarr::LidarrApi;
use crate::service::file_delete::{name, steps, tail};

/// What a service says about the place of its files.
#[derive(Debug, Clone, Default)]
pub(crate) struct Whereabouts {
    /// The folders it keeps titles in.
    roots: Vec<RootFolder>,
    disks: Vec<DiskRow>,
    homes: Vec<Home>,
    /// By folder, what it sees there; not every service tells.
    lying: BTreeMap<String, Vec<Lying>>,
}

/// So many of its other titles are looked for.
const MOST: usize = 200;

pub(super) fn folder_of(path: &str) -> &str {
    path.strip_suffix(name(path))
        .map_or(path, |d| d.trim_end_matches(['/', '\\']))
}

/// Asks for what `proven` needs.
pub(super) async fn ask(
    api: &dyn ArrApi,
    s: &Service,
    rows: &[Row],
) -> Result<Whereabouts, ArrError> {
    let mut w = Whereabouts::default();
    let Some(h) = s.entry.as_ref().map(|e| &e.holding) else {
        return Ok(w);
    };
    let paths: Vec<&str> = h
        .files
        .iter()
        .flatten()
        .filter_map(|f| f.path.as_deref())
        .collect();
    for dir in paths.iter().map(|p| folder_of(p)).collect::<BTreeSet<_>>() {
        if let Some(l) = api.lying(dir).await? {
            w.lying.insert(dir.to_owned(), l);
        }
    }
    if !paths.is_empty() {
        w.roots = api.root_folders().await?;
        w.disks = api.disks().await?;
    }
    let same = |p: &&str| rows.iter().any(|r| r.path == Path::new(p));
    if !paths.iter().all(same) {
        w.homes = api.homes().await?;
    }
    Ok(w)
}

/// The names two folders have in common at their end.
fn alike(folder: &str, here: &Path) -> usize {
    let there = steps(folder).unwrap_or_default();
    let mut n = 0;
    while n < there.len() && ends_with(here, &there[there.len() - n - 1..]) {
        n += 1;
    }
    n
}

fn same_inode(a: &std::fs::Metadata, b: &Path) -> bool {
    std::fs::metadata(b).is_ok_and(|b| (a.dev(), a.ino()) == (b.dev(), b.ino()))
}

/// The numbers of the files of this service that surely are the one of the library with the same end and size.
pub(super) fn proven(s: &Service, w: &Whereabouts, rows: &[Row]) -> BTreeSet<i64> {
    let Some(e) = &s.entry else {
        return BTreeSet::new();
    };
    let Some(folder) = &e.holding.folder else {
        return BTreeSet::new();
    };
    let of = |f: &crate::arr::FileRow| {
        let (id, path, size) = (f.id?, f.path.as_deref()?, f.size?);
        let r = only_one(rows, &tail(folder, path)?, size)?;
        let alike = seen_alike(path, r, w) && !on_another_disk(path, r, w);
        (alike && (r.path == Path::new(path) || moved(path, r, w, e.number))).then_some(id)
    };
    e.holding.files.iter().flatten().filter_map(of).collect()
}

/// What Lidarr says about the place of these files of an artist.
pub(crate) async fn ask_lidarr(
    api: &dyn LidarrApi,
    paths: &BTreeSet<&str>,
) -> Result<Whereabouts, ArrError> {
    let mut w = Whereabouts::default();
    if paths.is_empty() {
        return Ok(w);
    }
    for dir in paths.iter().map(|p| folder_of(p)).collect::<BTreeSet<_>>() {
        if let Some(l) = api.lying(dir).await? {
            w.lying.insert(dir.to_owned(), l);
        }
    }
    w.roots = api.root_folders().await?;
    w.disks = api.disks().await?;
    w.homes = api.homes().await?;
    Ok(w)
}

/// The same proof for one file of Lidarr's: `there` with this size surely is `here`.
pub(crate) fn proven_song(
    w: &Whereabouts,
    there: (&str, u64),
    artist: i64,
    here: &Path,
    roots: &[PathBuf],
) -> bool {
    let Ok(m) = std::fs::symlink_metadata(here) else {
        return false;
    };
    if !m.is_file() || m.len() != there.1 {
        return false;
    }
    let r = Row {
        ids: Vec::new(),
        hidden: false,
        path: here.to_owned(),
        roots: roots.to_vec(),
        size: m.len(),
        season: None,
        episodes: 0,
        uhd: None,
        extra: false,
        live: true,
        disk: OnDisk::Here(m.len()),
        modified: Some(m.mtime()),
        link: false,
    };
    let path = there.0;
    seen_alike(path, &r, w)
        && !on_another_disk(path, &r, w)
        && (r.path == Path::new(path) || moved(path, &r, w, artist))
}

/// Nothing the service sees at its place speaks against it: a file there when there is one here, written at the same time.
fn seen_alike(path: &str, r: &Row, w: &Whereabouts) -> bool {
    let Some(l) = w.lying.get(folder_of(path)) else {
        return true;
    };
    let there = l.iter().find(|x| x.name.as_deref() == Some(name(path)));
    match (r.disk, there) {
        (OnDisk::Here(_), Some(x)) => match (x.modified, r.modified) {
            // Some disks count in steps of two seconds.
            (Some(a), Some(b)) => a.abs_diff(b) <= 2,
            _ => true,
        },
        (OnDisk::Gone, None) => true,
        // It cannot be judged anyway.
        (OnDisk::Away, _) => true,
        _ => false,
    }
}

/// The folder of the service this path lies in, and how many steps deep that is.
fn root_of<'a>(path: &str, roots: &'a [RootFolder]) -> Option<(&'a RootFolder, usize)> {
    let there = steps(path)?;
    let within = |x: &'a RootFolder| {
        let l = steps(&x.path)?;
        there.starts_with(&l).then_some((x, l.len()))
    };
    roots.iter().filter_map(within).max_by_key(|(_, n)| *n)
}

/// How big a disk is and what is free on it, in bytes.
#[derive(Debug, Clone, Copy)]
struct Room {
    total: u64,
    free: u64,
}

const GB: u64 = 1_000_000_000;

impl Room {
    /// A disk nobody can have: how clouds and some network drives say that they do not know.
    const MADE_UP: u64 = 1_000_000 * GB;

    /// Free space moves while something is being loaded, and not everybody counts what is kept back for the system.
    fn as_free(self, free: u64) -> bool {
        self.free.abs_diff(free) <= (self.total / 10).max(50 * GB)
    }

    /// Surely two disks. The size decides; network drives round it. The free space only tells two disks of one size apart, and
    /// only when it is far off.
    fn is_another(self, o: Room) -> bool {
        if [self, o]
            .iter()
            .any(|x| !(1..Self::MADE_UP).contains(&x.total))
        {
            return false;
        }
        let most = self.total.max(o.total);
        self.total.abs_diff(o.total) > most / 100 || !self.as_free(o.free)
    }
}

/// The disk this folder lies on. `None`: it can not be read, or it is a pool (mergerfs, the shares of Unraid) or another file
/// system of a program, which adds up what lies below it as it likes.
fn room(folder: &Path) -> Option<Room> {
    #[cfg(target_os = "linux")]
    if rustix::fs::statfs(folder).ok()?.f_type == 0x6573_5546 {
        return None;
    }
    let s = rustix::fs::statvfs(folder).ok()?;
    Some(Room {
        total: s.f_blocks.checked_mul(s.f_frsize)?,
        free: s.f_bavail.checked_mul(s.f_frsize)?,
    })
}

/// The disk the service sees under this folder of its own. It does not list every one; the nearest it lists counts only when the
/// folder has as much free as that.
fn room_there(root: &RootFolder, disks: &[DiskRow]) -> Option<Room> {
    let there = steps(&root.path)?;
    let near = |d: &DiskRow| {
        let l = steps(&d.path)?;
        let room = Room {
            total: d.total?,
            free: d.free?,
        };
        there.starts_with(&l).then_some((l.len(), room))
    };
    let (_, room) = disks.iter().filter_map(near).max_by_key(|(n, _)| *n)?;
    let free = u64::try_from(root.free_space?).ok()?;
    room.as_free(free).then_some(room)
}

/// The folder of the service and the one of the library with the same end lie on two disks. What nobody says proves nothing.
fn on_another_disk(path: &str, r: &Row, w: &Whereabouts) -> bool {
    let two = || {
        let (root, above) = root_of(path, &w.roots)?;
        let here = r.path.ancestors().nth(steps(path)?.len() - above)?;
        Some(room(here)?.is_another(room_there(root, &w.disks)?))
    };
    two().unwrap_or(false)
}

/// The service has the file under another root than the library: is it surely the same folder?
fn moved(path: &str, r: &Row, w: &Whereabouts, number: i64) -> bool {
    // Its own path can be seen from here: then one look tells.
    if let Ok(m) = std::fs::metadata(path) {
        return same_inode(&m, &r.path);
    }
    let Some(there) = steps(path) else {
        return false;
    };
    let Some((root, above)) = root_of(path, &w.roots) else {
        return false;
    };
    let root = root.path.as_str();
    // Everything below the root has to be the same, not only the folder of the title.
    let below = &there[above..];
    if below.is_empty() || !ends_with(&r.path, below) {
        return false;
    }
    let Some(here) = r.path.ancestors().nth(below.len()) else {
        return false;
    };
    // The library may have the same place in another of its folders.
    let twice = |x: &PathBuf| {
        let other = x.join(below.iter().collect::<PathBuf>());
        other != r.path && other.exists()
    };
    if r.roots.iter().any(twice) {
        return false;
    }
    // The other titles below this root have to be here as well: a copy of a few films is another place.
    let missing = |root: &str| -> (usize, usize) {
        let Some(above) = steps(root) else {
            return (0, 0);
        };
        let folders = w.homes.iter().filter(|h| h.number != Some(number));
        let below = folders.filter_map(|h| {
            let l = steps(h.folder.as_deref()?)?;
            let l = l.strip_prefix(above.as_slice())?;
            (!l.is_empty()).then(|| l.iter().collect::<PathBuf>())
        });
        let l: Vec<PathBuf> = below.take(MOST).collect();
        (l.iter().filter(|x| !here.join(x).exists()).count(), l.len())
    };
    let fits = |(gone, all): (usize, usize)| gone * 5 <= all;
    let mine = missing(root);
    if !fits(mine) {
        return false;
    }
    // Another root of the service must not mean this folder as well.
    let close = alike(root, here);
    let roots = w.roots.iter().map(|x| x.path.as_str());
    roots.filter(|x| *x != root && steps(x).is_some()).all(|x| {
        let other = missing(x);
        Path::new(x) != here
            && match alike(x, here).cmp(&close) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Equal => mine.1 > 0 && (other.1 == 0 || !fits(other)),
                std::cmp::Ordering::Greater => false,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TB: u64 = 1000 * GB;

    fn at(total: u64, free: u64) -> Room {
        Room { total, free }
    }

    fn root(path: &str, free: u64) -> RootFolder {
        RootFolder {
            id: 1,
            path: path.into(),
            free_space: i64::try_from(free).ok(),
        }
    }

    fn disk(path: &str, total: u64, free: u64) -> DiskRow {
        DiskRow {
            path: path.into(),
            free: Some(free),
            total: Some(total),
        }
    }

    /// What the service says of its folder, against what is read here.
    fn another(here: Room, root: &RootFolder, disks: &[DiskRow]) -> bool {
        room_there(root, disks).is_some_and(|there| here.is_another(there))
    }

    /// The end of the path has to be the same, folder by folder and with the name of the file, whatever the roots are called.
    #[test]
    fn a_place_is_never_the_same_when_the_rest_of_the_path_or_the_name_differs() {
        let top = std::env::temp_dir().join(format!(
            "swiftly-moved-{}",
            engine_domain::Id::from_bytes(rand::random())
        ));
        let path = top.join("Filme/Film (1999)/Film.mkv");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "x").unwrap();
        let r = Row {
            ids: Vec::new(),
            hidden: false,
            roots: vec![top.join("Filme")],
            path,
            size: 1,
            season: None,
            episodes: 0,
            uhd: None,
            extra: false,
            live: true,
            disk: OnDisk::Here(1),
            modified: None,
            link: false,
        };
        let same = |at: &str, path: &str| {
            let w = Whereabouts {
                roots: vec![root(at, 1)],
                ..Whereabouts::default()
            };
            moved(path, &r, &w, 1)
        };
        for (at, path) in [
            ("/movies", "/movies/Film (1999)/Film.mkv"),
            ("/data/media", "/data/media/Filme/Film (1999)/Film.mkv"),
            (
                "/data/media/Filme",
                "/data/media/Filme/Film (1999)/Film.mkv",
            ),
        ] {
            assert!(same(at, path), "{path}");
        }
        for (at, path) in [
            // Another name of the file.
            ("/movies", "/movies/Film (1999)/Film 2.mkv"),
            ("/movies", "/movies/Film (1999)/Film.mp4"),
            ("/movies", "/movies/Film (1999)/film.mkv"),
            // Another folder of the title, or one more or less.
            ("/movies", "/movies/Film (2000)/Film.mkv"),
            ("/movies", "/movies/film (1999)/Film.mkv"),
            ("/movies", "/movies/A/Film (1999)/Film.mkv"),
            ("/movies", "/movies/Film (1999)/A/Film.mkv"),
            ("/movies", "/movies/Film.mkv/Film (1999)"),
            // Between the root and the title.
            ("/data/media", "/data/media/Movies/Film (1999)/Film.mkv"),
            ("/data", "/data/media/Filme/Film (1999)/Film.mkv"),
            // Not below a folder of the service at all.
            ("/tv", "/movies/Film (1999)/Film.mkv"),
        ] {
            assert!(!same(at, path), "{path} below {at}");
        }
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// One shared folder of the volume, mounted twice: `/volume1/video` is `/movies` there and `/media` here.
    #[test]
    fn a_synology_with_one_shared_folder_is_one_disk() {
        let there = [
            disk("/config", 15 * TB, 4 * TB),
            disk("/movies", 15 * TB, 4 * TB),
        ];
        let r = root("/movies", 4 * TB);
        assert!(!another(at(15 * TB, 4 * TB), &r, &there));
        // A download of 30 GB meanwhile.
        assert!(!another(at(15 * TB, 4 * TB - 30 * GB), &r, &there));
        // The second volume of the same box.
        assert!(another(at(7 * TB, 4 * TB), &r, &there));
    }

    /// `/mnt/user` there, one share here: the pool is not listed, and the nearest that is is the image of the containers.
    #[test]
    fn a_pool_the_service_does_not_list_proves_nothing() {
        let r = root("/data/media/movies", 20 * TB);
        assert!(!another(at(60 * TB, 20 * TB), &r, &[]));
        let others = [disk("/", 40 * GB, 20 * GB), disk("/config", TB, 500 * GB)];
        assert!(!another(at(60 * TB, 20 * TB), &r, &others));
        // A disk around the pool, with the pool not listed.
        let around = [disk("/data", 4 * TB, TB)];
        assert!(!another(at(60 * TB, 20 * TB), &r, &around));
    }

    /// NFS and SMB count in blocks of their own, and SMB may not know what is kept back for the system.
    #[test]
    fn a_network_drive_with_rounded_sizes_is_one_disk() {
        let (total, free) = (11_998_123_456_789, 2_345_678_901_234);
        let mib = |n: u64| n / 1_048_576 * 1_048_576;
        let there = [disk("/movies", total, free)];
        let r = root("/movies", free);
        assert!(!another(at(mib(total), mib(free)), &r, &there));
        assert!(!another(at(total, free + total / 20), &r, &there));
        // Rounded to tenths of a terabyte.
        assert!(!another(at(12 * TB, 2_300 * GB), &r, &there));
        assert!(another(at(10 * TB, free), &r, &there));
    }

    #[test]
    fn sizes_nobody_can_have_prove_nothing() {
        let r = root("/movies", 4 * TB);
        for total in [0, 1_125_899_906_842_624, u64::MAX] {
            assert!(!another(
                at(total, 0),
                &r,
                &[disk("/movies", 8 * TB, 4 * TB)]
            ));
            assert!(!another(
                at(8 * TB, 4 * TB),
                &r,
                &[disk("/movies", total, 4 * TB)]
            ));
        }
        let mut silent = disk("/movies", 8 * TB, 4 * TB);
        silent.total = None;
        assert!(!another(at(4 * TB, TB), &r, &[silent]));
        let mut quiet = root("/movies", 0);
        quiet.free_space = None;
        assert!(!another(
            at(4 * TB, TB),
            &quiet,
            &[disk("/movies", 8 * TB, 4 * TB)]
        ));
    }

    /// Two disks of one size, as bought in pairs: a mirror that is nearly full, the other half empty.
    #[test]
    fn two_disks_of_one_size_differ_by_far_in_what_is_free() {
        let there = [disk("/movies", 8 * TB, TB)];
        let r = root("/movies", TB);
        assert!(another(at(8 * TB, 4 * TB), &r, &there));
        assert!(!another(at(8 * TB, TB + 700 * GB), &r, &there));
    }
}
