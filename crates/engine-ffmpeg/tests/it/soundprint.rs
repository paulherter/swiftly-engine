//! Alike stands with alike: invented music of eight kinds goes through the real ffmpeg, is
//! described and compared. Skipped without ffmpeg.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use engine_domain::Id;
use engine_domain::soundprint::{GENRES, Sound, SoundIndex, SoundRow};
use engine_ffmpeg::soundprint::{PIECE_S, PIECES, RATE, describe, measure};

use crate::common::have_ffmpeg;
use crate::sounds::{KINDS, song};

const VERSIONS: u32 = 8;

fn wav(path: &Path, pcm: &[f32]) {
    let size = pcm.len() as u32 * 2;
    let mut b = Vec::with_capacity(size as usize + 44);
    b.extend(b"RIFF");
    b.extend((size + 36).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1u16, 1].iter().flat_map(|x| x.to_le_bytes()));
    b.extend([RATE, RATE * 2].iter().flat_map(|x| x.to_le_bytes()));
    b.extend([2u16, 16].iter().flat_map(|x| x.to_le_bytes()));
    b.extend(b"data");
    b.extend(size.to_le_bytes());
    b.extend(
        pcm.iter()
            .flat_map(|x| ((x * 32767.0) as i16).to_le_bytes()),
    );
    std::fs::write(path, b).unwrap();
}

fn heard(path: &Path, seconds: f32) -> Option<Sound> {
    let no = AtomicBool::new(false);
    let ms = Some((seconds * 1000.0) as i64);
    measure(Path::new("ffmpeg"), false, path, ms, &no, &no)
}

fn id(kind: usize, version: u32) -> Id {
    let mut b = [0u8; 16];
    (b[0], b[1]) = (kind as u8 + 1, version as u8);
    Id::from_bytes(b)
}

fn row(track: Id, sound: Sound) -> SoundRow {
    SoundRow {
        track,
        // Every song is an artist of its own: only the sound can bring two together.
        album: None,
        artist: Some(track),
        title: 1,
        year: None,
        genres: [0; GENRES],
        sound: Some(sound),
    }
}

#[test]
fn alike_stands_with_alike() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut rows = Vec::new();
    for kind in (0..8).take(KINDS.len()) {
        for v in 0..VERSIONS {
            let path = tmp.path().join("song.wav");
            wav(&path, &song(kind, v, 60.0));
            rows.push(row(id(kind, v), heard(&path, 60.0).expect("described")));
        }
    }
    let index = SoundIndex::build(rows);
    let (mut first, mut right, mut all) = (0, 0, 0);
    for (kind, name) in KINDS.iter().enumerate() {
        let mut here = 0;
        for v in 0..VERSIONS {
            let near = index.near_track(id(kind, v), 5);
            let same = |i: &&Id| i.as_bytes()[0] == kind as u8 + 1;
            first += usize::from(near.first().is_some_and(|i| same(&i)));
            here += near.iter().filter(same).count();
        }
        println!("{:>10}: {here} of {} neighbours", name, VERSIONS * 5);
        assert!(here >= 28, "{}: {here} of 40", name);
        right += here;
        all += VERSIONS as usize * 5;
    }
    println!("nearest right {first} of 64, neighbours right {right} of {all}");
    assert!(first >= 61, "{first} of 64");
    assert!(right * 100 >= all * 92, "{right} of {all}");
}

#[test]
fn the_same_song_in_another_format_is_a_copy_and_another_sound_is_not() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for (kind, name) in KINDS.iter().enumerate() {
        let path = tmp.path().join("song.wav");
        wav(&path, &song(kind, 0, 60.0));
        let small: PathBuf = tmp.path().join("song.ogg");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&path)
            .args(["-c:a", "aac", "-b:a", "96k", "-f", "matroska"])
            .arg(&small)
            .status()
            .unwrap();
        assert!(made.success());
        let other = tmp.path().join("other.wav");
        wav(&other, &song((kind + 1) % KINDS.len(), 0, 60.0));
        let [a, b, c] = [&path, &small, &other].map(|p| heard(p, 60.0).unwrap());
        let mut rows = vec![row(id(0, 1), a), row(id(0, 2), b), row(id(0, 3), c)];
        rows.iter_mut().for_each(|r| r.artist = Some(id(9, 9)));
        let index = SoundIndex::build(rows);
        let all = [id(0, 1), id(0, 2), id(0, 3)];
        let copies = index.copies(&[id(0, 1)], all.into_iter());
        assert_eq!(copies, [id(0, 2)].into(), "{}", name);
    }
}

#[test]
fn silence_a_second_of_sound_and_a_broken_file_have_no_description() {
    assert!(describe(&vec![0.0; (RATE * PIECE_S * PIECES) as usize]).is_none());
    assert!(describe(&song(0, 0, 1.0)).is_none());
    assert!(describe(&[]).is_none());
    assert!(describe(&song(0, 0, 4.0)).is_some(), "a short song has one");
    if have_ffmpeg() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.mp3");
        std::fs::write(&path, b"no music").unwrap();
        assert!(heard(&path, 60.0).is_none());
    }
}

/// Decoding (its own process, as in the job) and describing, for a song of four minutes.
#[test]
#[ignore = "timing; run on a quiet machine"]
fn a_song_takes_well_under_a_second_of_cpu() {
    let tmp = tempfile::tempdir().unwrap();
    let wave = tmp.path().join("song.wav");
    wav(&wave, &song(5, 0, 240.0));
    let cpu = |path: &Path| {
        let out = Command::new("/usr/bin/time")
            .args(["-p", "ffmpeg"])
            .args(engine_ffmpeg::soundprint::build_argv(path, Some(240_000)))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        let of = |k: &str| -> f64 {
            let l = text.lines().find_map(|l| l.strip_prefix(k));
            l.unwrap().trim().parse().unwrap()
        };
        of("user") + of("sys")
    };
    let pcm = song(5, 0, 36.0);
    let t = std::time::Instant::now();
    for _ in 0..20 {
        assert!(describe(&pcm).is_some());
    }
    let own = t.elapsed().as_secs_f64() / 20.0;
    for (name, codec, rate) in [
        ("flac", "flac", "44100"),
        ("flac 96 kHz", "flac", "96000"),
        ("mp3", "libmp3lame", "44100"),
        ("m4a", "aac", "44100"),
    ] {
        let path = tmp.path().join("coded.mka");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&wave)
            .args(["-c:a", codec, "-ar", rate, "-ac", "2"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(ok.success());
        let all = cpu(&path) + own;
        println!("{name}: {all:.3} s, of it {own:.3} s own work");
        assert!(all < 1.0);
    }
}
