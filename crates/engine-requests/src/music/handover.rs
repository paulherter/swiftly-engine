//! A finished download enters the library in one step. Its files are gathered in a hidden folder
//! next to the target (the scan skips those), and the folder gets its name only when all of them
//! are there; the sources go last. The plan is saved with the job before the first file, so after
//! a stop at any point the next round goes on where this one ended.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Pause after trouble with the disk, doubled each time.
const RETRY_FIRST_MS: i64 = 60_000;
const RETRY_MAX_MS: i64 = 3_600_000;

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Piece {
    from: PathBuf,
    /// Below the album folder.
    rel: PathBuf,
    size: u64,
    /// Not ours: copied, and the source stays.
    ours: bool,
    /// A picture: the album is whole without it.
    extra: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(super) struct Handover {
    /// The hidden folder, with a name of its own for every plan. Everything in it is a copy or a
    /// link made here.
    work: PathBuf,
    /// The album folder; the file itself for a single track in a shared folder.
    dest: PathBuf,
    /// The name it gets when nobody has it.
    wish: PathBuf,
    single: bool,
    files: Vec<Piece>,
    /// The folder all downloads end up in: never removed.
    top: PathBuf,
    /// The download's own folder, removed with what is left in it.
    own_dir: Option<PathBuf>,
    tries: u32,
}

/// What is handed over.
pub(super) struct Load<'a> {
    pub name: &'a str,
    /// One track into the shared folder of its album.
    pub single: bool,
    /// Source, path below the album folder, ours.
    pub files: Vec<(PathBuf, PathBuf, bool)>,
    pub pictures: Vec<(PathBuf, bool)>,
    pub top: &'a str,
    pub own_dir: Option<PathBuf>,
}

/// The disk of the library is away: an import folder in its bare mount point would hide the album
/// and make the library look deleted.
pub(super) const AWAY: &str = "The media folder can not be reached";

pub(super) enum End {
    /// The album folder (or the folder of the track) in the library.
    Done(PathBuf),
    /// Nobody wants it any more.
    Gone,
    /// Trouble with the disk: go on later.
    Later(String),
    /// A source is not there or not what it was.
    Broken(String),
}

enum Stop {
    Later(String),
    Broken(String),
}

fn size(p: &Path) -> Option<u64> {
    std::fs::symlink_metadata(p)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
}

fn free(wish: &Path, single: bool) -> PathBuf {
    let text = |x: Option<&std::ffi::OsStr>| {
        x.map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let (stem, ext) = if single {
        let ext = wish.extension().map(|x| format!(".{}", text(Some(x))));
        (text(wish.file_stem()), ext.unwrap_or_default())
    } else {
        (text(wish.file_name()), String::new())
    };
    let mut to = wish.to_path_buf();
    let mut n = 1;
    while to.symlink_metadata().is_ok() {
        n += 1;
        to = wish.with_file_name(format!("{stem} ({n}){ext}"));
    }
    to
}

impl Handover {
    /// A plan for a checked download into `base`. Nothing is touched yet.
    pub fn new(base: &Path, load: Load<'_>) -> Result<Self, String> {
        let Load {
            name,
            single,
            files,
            pictures,
            top,
            own_dir,
        } = load;
        let mut pieces = Vec::new();
        for (from, rel, ours) in files {
            if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
                return Err("An unsafe file name came with the download".into());
            }
            let size = size(&from).ok_or("A file of the download is gone")?;
            pieces.push(Piece {
                from,
                rel,
                size,
                ours,
                extra: false,
            });
        }
        let first = pieces.first().ok_or("The download holds no audio files")?;
        let mut wish = base.join(name);
        if single {
            wish.push(&first.rel);
        }
        for (from, ours) in pictures {
            if let (Some(size), Some(rel)) = (size(&from), from.file_name().map(PathBuf::from)) {
                pieces.push(Piece {
                    from,
                    rel,
                    size,
                    ours,
                    extra: true,
                });
            }
        }
        let mark = super::slskd::to_hex(&rand::random::<[u8; 8]>());
        Ok(Handover {
            work: base.join(format!(".swiftly-{mark}")),
            dest: free(&wish, single),
            wish,
            single,
            files: pieces,
            top: PathBuf::from(top),
            own_dir,
            tries: 0,
        })
    }

    /// The folder it goes into.
    pub fn base(&self) -> &Path {
        self.work.parent().unwrap_or(&self.work)
    }

    /// The tracks as they lie in the library once it is done, without the pictures.
    pub fn tracks(&self) -> Vec<PathBuf> {
        if self.single {
            return vec![self.dest.clone()];
        }
        let tracks = self.files.iter().filter(|p| !p.extra);
        tracks.map(|p| self.dest.join(&p.rel)).collect()
    }

    /// How long to wait after trouble with the disk.
    pub fn pause(&mut self) -> i64 {
        self.tries = self.tries.saturating_add(1);
        (RETRY_FIRST_MS << (self.tries - 1).min(10)).min(RETRY_MAX_MS)
    }

    /// Removes what was gathered so far; the sources and the library stay. The folder changes its
    /// name first: a round that runs right now gives the library the whole album or nothing.
    pub fn undo(&self) {
        let mut gone = self.work.clone().into_os_string();
        gone.push(".gone");
        let gone = PathBuf::from(gone);
        let _ = std::fs::remove_dir_all(&gone);
        if std::fs::rename(&self.work, &gone).is_ok() {
            let _ = std::fs::remove_dir_all(&gone);
        }
    }

    /// Did the album get its name already? Then every file lies there whole and none is left in
    /// the hidden folder.
    pub fn published(&self) -> bool {
        let mut files = self.files.iter().filter(|p| !p.extra);
        if self.single {
            files.all(|p| {
                size(&self.dest) == Some(p.size) && size(&self.work.join(&p.rel)).is_none()
            })
        } else {
            !self.work.exists() && files.all(|p| size(&self.dest.join(&p.rel)) == Some(p.size))
        }
    }

    /// Does the work that is left. `wanted` is asked between the files, `save` keeps a changed
    /// plan (`false`: the job is gone).
    pub fn run(&mut self, wanted: impl Fn() -> bool, save: impl Fn(&Self) -> bool) -> End {
        if !self.published() {
            for p in &self.files {
                if !wanted() {
                    self.undo();
                    return End::Gone;
                }
                match self.fetch(p) {
                    Err(_) if p.extra => {}
                    Err(Stop::Later(m)) => return End::Later(m),
                    Err(Stop::Broken(m)) => {
                        self.undo();
                        return End::Broken(m);
                    }
                    Ok(()) => {}
                }
            }
            loop {
                if !wanted() {
                    self.undo();
                    return End::Gone;
                }
                match self.publish() {
                    Ok(true) => break,
                    // Somebody took the name meanwhile.
                    Ok(false) => {
                        self.dest = free(&self.wish, self.single);
                        if !save(self) {
                            self.undo();
                            return End::Gone;
                        }
                    }
                    Err(e) => return End::Later(format!("Could not move the album: {e}")),
                }
            }
        }
        self.clear();
        let folder = match self.dest.parent() {
            Some(d) if self.single => d.to_path_buf(),
            _ => self.dest.clone(),
        };
        End::Done(folder)
    }

    /// One file into the hidden folder. It gets its name there only when it is whole.
    fn fetch(&self, p: &Piece) -> Result<(), Stop> {
        let to = self.work.join(&p.rel);
        if size(&to) == Some(p.size) {
            return Ok(());
        }
        if size(&p.from) != Some(p.size) {
            return Err(Stop::Broken("A file of the download is gone".into()));
        }
        let mut part = to.clone().into_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        self.gather(p, &part)
            .and_then(|()| {
                if size(&part) == Some(p.size) {
                    std::fs::rename(&part, &to)
                } else {
                    Err(std::io::Error::other("the copy is not whole"))
                }
            })
            .map_err(|e| Stop::Later(format!("Could not copy a file: {e}")))
    }

    fn gather(&self, p: &Piece, part: &Path) -> std::io::Result<()> {
        if let Some(d) = part.parent() {
            std::fs::create_dir_all(d)?;
        }
        if part.symlink_metadata().is_ok() {
            std::fs::remove_file(part)?;
        }
        // On the same file system a second name costs nothing.
        if p.ours && std::fs::hard_link(&p.from, part).is_ok() {
            return Ok(());
        }
        std::fs::copy(&p.from, part)?;
        // The source goes later: its copy has to be on the disk by then.
        std::fs::File::open(part)?.sync_all()
    }

    /// `false`: the name is taken.
    fn publish(&self) -> std::io::Result<bool> {
        if self.dest.symlink_metadata().is_ok() {
            return Ok(false);
        }
        let whole = |p: &Piece| p.extra || size(&self.work.join(&p.rel)) == Some(p.size);
        if !self.files.iter().all(whole) {
            return Err(std::io::Error::other("the album is not whole"));
        }
        let from = match self.files.first() {
            Some(p) if self.single => {
                if let Some(d) = self.dest.parent() {
                    std::fs::create_dir_all(d)?;
                }
                self.work.join(&p.rel)
            }
            _ => self.work.clone(),
        };
        match std::fs::rename(from, &self.dest) {
            Ok(()) => {
                if self.single {
                    self.undo();
                }
                Ok(true)
            }
            Err(_) if self.dest.symlink_metadata().is_ok() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The album is in the library: its sources go, and the folders that are empty then.
    fn clear(&self) {
        if self.single {
            self.undo();
        }
        let mut dirs: Vec<&Path> = Vec::new();
        for p in &self.files {
            if p.ours {
                let _ = std::fs::remove_file(&p.from);
            }
            let depth = p.rel.components().count();
            dirs.extend(p.from.ancestors().skip(1).take(depth));
        }
        if let Some(d) = &self.own_dir {
            let _ = std::fs::remove_dir_all(d);
        }
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        dirs.dedup();
        for d in dirs {
            // Only an empty folder goes.
            if d != self.top {
                let _ = std::fs::remove_dir(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dirs(PathBuf);

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Dirs {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir()
                .join(format!("swiftly-handover-{}-{name}", std::process::id()));
            std::fs::create_dir_all(d.join("music")).unwrap();
            Dirs(d)
        }

        /// A finished download of three tracks, and its plan.
        fn load(&self, ours: bool) -> Handover {
            let own = self.0.join("done/A");
            std::fs::create_dir_all(&own).unwrap();
            let files = ["1.flac", "2.flac", "3.flac"]
                .map(|n| {
                    std::fs::write(own.join(n), format!("track {n}")).unwrap();
                    (own.join(n), PathBuf::from(n), ours)
                })
                .to_vec();
            let top = self.0.join("done").to_string_lossy().into_owned();
            let load = Load {
                name: "A",
                single: false,
                files,
                pictures: Vec::new(),
                top: &top,
                own_dir: None,
            };
            Handover::new(&self.0.join("music"), load).unwrap()
        }

        fn names(&self, at: &str) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.0.join(at))
                .map(|d| {
                    d.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            v
        }
    }

    /// The plan as the next start of the engine reads it.
    fn saved(h: &Handover) -> Handover {
        serde_json::from_value(serde_json::to_value(h).unwrap()).unwrap()
    }

    const TRACKS: [&str; 3] = ["1.flac", "2.flac", "3.flac"];

    #[test]
    fn a_stop_in_the_middle_goes_on_with_the_missing_and_the_half_files() {
        let d = Dirs::new("middle");
        let h = d.load(true);
        // One file is there, the second is half copied, a half one even has its full name.
        h.fetch(&h.files[0]).ok().unwrap();
        std::fs::write(h.work.join("2.flac.part"), "tra").unwrap();
        std::fs::write(h.work.join("3.flac"), "tr").unwrap();
        assert_eq!(d.names("music").len(), 1, "only the hidden folder");
        assert!(d.names("music")[0].starts_with('.'));
        let end = saved(&h).run(|| true, |_| true);
        assert!(matches!(end, End::Done(x) if x == d.0.join("music/A")));
        assert_eq!(d.names("music"), ["A"]);
        assert_eq!(d.names("music/A"), TRACKS);
        for t in TRACKS {
            let text = std::fs::read_to_string(d.0.join("music/A").join(t)).unwrap();
            assert_eq!(text, format!("track {t}"));
        }
        assert!(d.names("done").is_empty(), "the sources are gone");
        assert!(
            d.0.join("done").is_dir(),
            "the folder of all downloads stays"
        );
    }

    #[test]
    fn a_stop_right_after_the_album_got_its_name_makes_no_second_one() {
        let d = Dirs::new("named");
        let h = d.load(true);
        for p in &h.files {
            h.fetch(p).ok().unwrap();
        }
        assert!(h.publish().unwrap());
        // One source is gone already.
        std::fs::remove_file(&h.files[0].from).unwrap();
        let end = saved(&h).run(|| true, |_| true);
        assert!(matches!(end, End::Done(x) if x == d.0.join("music/A")));
        assert_eq!(d.names("music"), ["A"]);
        assert_eq!(d.names("music/A"), TRACKS);
        assert!(d.names("done").is_empty());
    }

    #[test]
    fn a_folder_somebody_else_made_meanwhile_stays_and_the_new_name_is_saved_first() {
        let d = Dirs::new("taken");
        let mut h = d.load(true);
        let other = d.0.join("music/A");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("1.flac"), "somebody else").unwrap();
        let kept = std::cell::RefCell::new(None);
        let end = h.run(
            || true,
            |h| {
                assert!(!h.dest.exists(), "saved before it is used");
                *kept.borrow_mut() = Some(saved(h).dest);
                true
            },
        );
        let new = d.0.join("music/A (2)");
        assert!(matches!(end, End::Done(x) if x == new));
        assert_eq!(kept.into_inner(), Some(new));
        assert_eq!(d.names("music/A (2)"), TRACKS);
        assert_eq!(d.names("music/A"), ["1.flac"]);
        let text = std::fs::read_to_string(other.join("1.flac")).unwrap();
        assert_eq!(text, "somebody else");
    }

    #[test]
    fn files_that_are_not_ours_are_copied_and_stay() {
        use std::os::unix::fs::MetadataExt;
        let d = Dirs::new("foreign");
        let mut h = d.load(false);
        assert!(matches!(h.run(|| true, |_| true), End::Done(_)));
        assert_eq!(d.names("done/A"), TRACKS);
        let inode = |p: &str| std::fs::metadata(d.0.join(p)).unwrap().ino();
        assert_ne!(
            inode("done/A/1.flac"),
            inode("music/A/1.flac"),
            "no shared content"
        );
    }

    #[test]
    fn an_unwanted_album_and_a_lost_source_leave_nothing_behind() {
        let d = Dirs::new("unwanted");
        let mut h = d.load(true);
        let asked = std::cell::Cell::new(0);
        let end = h.run(
            || {
                asked.set(asked.get() + 1);
                asked.get() < 3
            },
            |_| true,
        );
        assert!(matches!(end, End::Gone));
        assert!(d.names("music").is_empty());
        assert_eq!(d.names("done/A"), TRACKS, "the download stays");
        std::fs::remove_file(d.0.join("done/A/3.flac")).unwrap();
        assert!(matches!(h.run(|| true, |_| true), End::Broken(_)));
        assert!(d.names("music").is_empty());
    }
    #[test]
    fn an_album_withdrawn_at_the_last_moment_never_comes_half() {
        let d = Dirs::new("last");
        let h = d.load(true);
        h.fetch(&h.files[0]).ok().unwrap();
        h.undo();
        // The round that runs right now did not notice yet.
        h.fetch(&h.files[1]).ok().unwrap();
        h.fetch(&h.files[2]).ok().unwrap();
        assert!(h.publish().is_err());
        h.undo();
        assert!(d.names("music").is_empty());
    }

    #[test]
    fn a_track_joins_its_album_once_and_replaces_nothing() {
        let d = Dirs::new("track");
        let theirs = d.0.join("music/A/1.flac");
        std::fs::create_dir_all(d.0.join("music/A")).unwrap();
        std::fs::write(&theirs, "somebody else").unwrap();
        let from = d.0.join("1.flac");
        std::fs::write(&from, "track").unwrap();
        let top = d.0.to_string_lossy().into_owned();
        let load = Load {
            name: "A",
            single: true,
            files: vec![(from, "1.flac".into(), true)],
            pictures: Vec::new(),
            top: &top,
            own_dir: None,
        };
        let h = Handover::new(&d.0.join("music"), load).unwrap();
        // Stopped twice: before and after the track got its name.
        h.fetch(&h.files[0]).ok().unwrap();
        assert!(saved(&h).publish().unwrap());
        for _ in 0..2 {
            let end = saved(&h).run(|| true, |_| true);
            assert!(matches!(end, End::Done(x) if x == d.0.join("music/A")));
        }
        assert_eq!(d.names("music/A"), ["1 (2).flac", "1.flac"]);
        assert_eq!(std::fs::read_to_string(theirs).unwrap(), "somebody else");
        assert_eq!(d.names("music"), ["A"]);
    }
}
