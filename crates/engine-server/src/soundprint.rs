//! Listens to the songs of the library, so that the radio and "similar" know what sounds alike
//! (`engine_domain::soundprint`). On until the setting `music.sound` says otherwise. Made for a
//! small box: three short pieces of a song, one song at a time at the lowest CPU and IO priority, a
//! rest as long as the work after each; only in the hours of the background tasks, never while
//! somebody plays or a film is converted or other programs keep the machine busy. It does not start
//! a sleeping disk: it begins when the disk was used by something else, and goes on from there.
//! Every song is stored on its own, so a restart goes on with the next one.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_core::Core;
use engine_db::Store;
use engine_domain::soundprint::{SoundRepo, run_batch};
use engine_domain::{LibraryKind, LibraryRepo};

use crate::disks::{DiskWatch, System};
use crate::gate::{Gate, Permit};

const BATCH: u32 = 200;
const FIRST: Duration = Duration::from_secs(90);
/// Until the next look at the clock, the players and the disk.
const IDLE: Duration = Duration::from_secs(60);
/// Until the next look for new songs, once every song is described.
const ALL_DONE: Duration = Duration::from_secs(30 * 60);
const REST_MIN: Duration = Duration::from_millis(100);
const REST_MAX: Duration = Duration::from_secs(30);

/// Stops the worker when dropped.
pub struct SoundJob {
    stop: Arc<AtomicBool>,
}

impl Drop for SoundJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The folders of the music libraries.
fn folders(store: &Store) -> Vec<PathBuf> {
    let all = LibraryRepo::list(store).unwrap_or_default();
    all.into_iter()
        .filter(|l| l.kind == LibraryKind::Music)
        .flat_map(|l| l.roots)
        .collect()
}

/// Every music folder can be read without starting a disk. Where the system does not say (a share,
/// another system than Linux) it can when the server itself read there a moment ago.
fn awake(disks: &mut DiskWatch, folders: &[PathBuf], used_lately: bool) -> bool {
    // Every folder is looked at, so that the next look has something to compare with.
    let all = folders.iter().map(|f: &PathBuf| disks.awake(Path::new(f)));
    let all: Vec<Option<bool>> = all.collect();
    !all.is_empty() && all.into_iter().all(|a| a.unwrap_or(used_lately))
}

struct Job {
    core: Core,
    store: Store,
    ffmpeg: PathBuf,
    /// `ionice` is there.
    low_io: bool,
    gate: Arc<Gate>,
    stop: Arc<AtomicBool>,
}

impl Job {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Asked before every song.
    fn may_work(&self) -> bool {
        !self.stopped()
            && self.gate.permit() == Permit::Any
            && !self.gate.is_busy()
            && !self.core.converts_now()
            && self.core.music_sound_enabled()
    }

    /// The next songs, until somebody plays, the hours end or the batch is through.
    fn pass(&self) -> engine_domain::Result<u32> {
        let (now, pause) = (now_ms(), self.gate.run_flag());
        let songs = SoundRepo::todo(&self.store, now, BATCH)?;
        run_batch(&self.store, now, &songs, &|| self.may_work(), &mut |song| {
            let path = crate::acoustid::file_path(&self.store, song.file).ok()?;
            let begun = Instant::now();
            let sound = engine_ffmpeg::soundprint::measure(
                &self.ffmpeg,
                self.low_io,
                &path,
                song.duration_ms,
                &self.stop,
                &pause,
            );
            self.gate.note_disk_used();
            sleep(&self.stop, begun.elapsed().clamp(REST_MIN, REST_MAX));
            sound
        })
    }

    fn run(&self) {
        sleep(&self.stop, FIRST);
        let mut disks = DiskWatch::new(Box::new(System));
        // The first radio after a start does not have to wait for the index.
        if !self.stopped() && !folders(&self.store).is_empty() {
            let _ = self.core.music_sound_index();
        }
        while !self.stopped() {
            let rest = if !self.may_work() {
                IDLE
            } else {
                let lately = self.gate.disk_used_lately();
                if awake(&mut disks, &folders(&self.store), lately) {
                    match self.pass() {
                        Ok(0) if self.may_work() => ALL_DONE,
                        Ok(0) => IDLE,
                        Ok(n) => {
                            tracing::debug!(songs = n, "listened to songs");
                            continue;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "songs that sound alike: a batch failed");
                            IDLE
                        }
                    }
                } else {
                    IDLE
                }
            };
            sleep(&self.stop, rest);
        }
    }
}

pub fn start(core: Core, store: Store, ffmpeg: PathBuf, gate: Arc<Gate>) -> SoundJob {
    let stop = Arc::new(AtomicBool::new(false));
    let job = Job {
        core,
        store,
        ffmpeg,
        low_io: std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ionice").is_file())),
        gate,
        stop: Arc::clone(&stop),
    };
    let spawned = std::thread::Builder::new()
        .name("music-sound".into())
        .spawn(move || {
            crate::gate::lower_priority();
            job.run();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "the job for songs that sound alike can not start");
    }
    SoundJob { stop }
}

fn sleep(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(
            Duration::from_millis(250).min(end.saturating_duration_since(Instant::now())),
        );
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::process::Command;

    use engine_core::{CoreConfig, Repos};
    use engine_db::DbOptions;
    use engine_domain::*;

    use super::*;
    use crate::clock::FakeClock;
    use crate::gate::Window;

    fn node(library: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
        ItemUpsert {
            library,
            kind,
            parent,
            existing: None,
            logical_key: format!("{}:{title}", kind.as_str()),
            content_key: format!("{}:{title}", kind.as_str()),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }
    }

    /// A job over real files: `waves` become songs of one minute each, made by ffmpeg.
    fn job(tmp: &Path, waves: &[&str]) -> Option<(Job, Arc<FakeClock>)> {
        let store = Store::open(&tmp.join("e.db"), DbOptions::default()).unwrap();
        let root = std::fs::canonicalize(tmp).unwrap().join("music");
        std::fs::create_dir_all(&root).unwrap();
        let library = LibraryRepo::create(
            &store,
            NewLibrary {
                name: "Music".into(),
                kind: LibraryKind::Music,
                roots: vec![root.clone()],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap();
        let dir = DirRef {
            library: library.id,
            abs_path: root.clone(),
        };
        DirRepo::upsert(&store, &dir, None, 0, 0, 0, 1).unwrap();
        for (i, wave) in waves.iter().enumerate() {
            let name = format!("{i}.flac");
            let made = Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i", wave, "-t", "60"])
                .args(["-ac", "2", "-ar", "44100"])
                .arg(root.join(&name))
                .status();
            if !made.is_ok_and(|s| s.success()) {
                return None;
            }
            let album = Some(ParentRef::InBatch(0));
            let mut track = node(
                library.id,
                ItemKind::Track,
                &name,
                Some(ParentRef::InBatch(1)),
            );
            track.files = vec![FileUpsert {
                dir: dir.clone(),
                name,
                size: 1,
                mtime_ns: 1,
                created_ms: None,
                inode: None,
                kind: FileKind::Audio,
                part_no: None,
                version_label: None,
                probe_tier: 1,
                media: Some(Tier1Info {
                    container: "flac".into(),
                    duration_ms: Some(60_000),
                    bitrate: None,
                    streams: vec![],
                    tags: None,
                }),
                existing_file: None,
            }];
            let batch = vec![
                node(library.id, ItemKind::Artist, &format!("Artist {i}"), None),
                node(library.id, ItemKind::Album, &format!("Album {i}"), album),
                track,
            ];
            ItemRepo::upsert_batch(&store, batch).unwrap();
        }
        let core = Core::new(
            Repos::from_one(store.clone()),
            CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
        .with_music_sound(Arc::new(store.clone()));
        // 01:00 at night.
        let clock = Arc::new(FakeClock::new(1_800_000_000 / 86_400 * 86_400 + 3_600));
        let gate = Gate::new(
            Window::DEFAULT,
            Arc::clone(&clock) as Arc<dyn crate::clock::Clock>,
            Box::new(|_| 0),
            Arc::new(AtomicBool::new(true)),
        );
        let job = Job {
            core,
            store,
            ffmpeg: "ffmpeg".into(),
            low_io: false,
            gate,
            stop: Arc::default(),
        };
        Some((job, clock))
    }

    const WAVES: [&str; 4] = [
        "sine=f=220",
        "anoisesrc=c=white:a=0.3:s=1",
        "anoisesrc=c=white:a=0.3:s=2",
        "anullsrc",
    ];

    #[test]
    fn real_files_are_heard_at_night_while_nobody_plays_and_only_once() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((job, clock)) = job(tmp.path(), &WAVES) else {
            eprintln!("no ffmpeg");
            return;
        };
        let state = || {
            let c = SoundRepo::counts(&job.store, now_ms()).unwrap();
            (c.described, c.waiting)
        };
        // At noon nothing happens.
        clock.advance(11 * 3600);
        assert_eq!((job.pass().unwrap(), state()), (0, (0, 4)));
        clock.advance(13 * 3600);
        // Somebody presses play after the first song.
        let plays = Arc::new(AtomicBool::new(false));
        let (p, store) = (Arc::clone(&plays), job.store.clone());
        job.gate.set_playing_source(move |_| {
            let one = SoundRepo::counts(&store, now_ms()).unwrap().described >= 1;
            one && !p.swap(true, Ordering::SeqCst)
        });
        assert_eq!((job.pass().unwrap(), state()), (1, (1, 3)));
        assert!(!job.may_work(), "two minutes of quiet first");
        clock.advance(180);
        // The rest, after what may have been a restart; silence has no description.
        assert_eq!((job.pass().unwrap(), state()), (3, (3, 0)));
        assert_eq!(job.pass().unwrap(), 0, "everything is heard");
        let index = job.core.music_sound_index().unwrap();
        let songs = SoundRepo::songs(&job.store).unwrap();
        let heard = |n: u32| {
            let name = engine_domain::soundprint::title_number(&format!("{n}.flac"));
            songs.iter().find(|s| s.title == name).unwrap().track
        };
        assert_eq!(index.near_track(heard(1), 1), [heard(2)], "noise and noise");
    }

    #[test]
    fn off_nothing_is_heard() {
        let tmp = tempfile::tempdir().unwrap();
        let Some((job, _)) = job(tmp.path(), &WAVES[..1]) else {
            return;
        };
        let off = engine_core::settings::Key::MusicSound;
        job.core.settings().set_bool(off, false, 1).unwrap();
        assert_eq!(job.pass().unwrap(), 0);
    }

    struct Nothing;
    impl crate::disks::Kernel for Nothing {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn where_the_system_says_nothing_the_own_reading_counts() {
        let mut d = DiskWatch::new(Box::new(Nothing));
        let music = [PathBuf::from("/music")];
        assert!(!awake(&mut d, &music, false));
        assert!(awake(&mut d, &music, true));
        assert!(!awake(&mut d, &[], true), "no music library, nothing to do");
    }
}
