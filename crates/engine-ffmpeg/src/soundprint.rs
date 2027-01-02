//! What a song sounds like, as a short row of numbers: timbre, texture, rhythm, tonality and
//! energy of three short pieces of it. Songs whose numbers lie close sound alike. The numbers come
//! from plain signal processing (mel bands, cepstrum, autocorrelation) written here; ffmpeg only
//! decodes. Nothing is learned from other music and nothing leaves the server.

use std::f32::consts::PI;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub use engine_domain::soundprint::DIMS;

/// Samples per second the analysis works with (mono).
pub const RATE: u32 = 22_050;
/// Seconds of one piece.
pub const PIECE_S: u32 = 12;
/// Pieces per song.
pub const PIECES: u32 = 3;
/// A song that takes longer than this is given up (36 seconds decode in a tenth of a second).
const LIMIT: Duration = Duration::from_secs(120);

const FRAME: usize = 2048;
const HOP: usize = 512;
const MELS: usize = 40;
const CEPS: usize = 12;
/// Less sound than this says nothing.
const MIN_FRAMES: usize = 86;

/// A radix-2 FFT of one fixed size, real input.
struct Fft {
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<usize>,
}

impl Fft {
    fn new(n: usize) -> Self {
        let bits = n.trailing_zeros();
        let angle = |i: usize| -2.0 * PI * i as f32 / n as f32;
        Fft {
            cos: (0..n / 2).map(|i| angle(i).cos()).collect(),
            sin: (0..n / 2).map(|i| angle(i).sin()).collect(),
            rev: (0..n)
                .map(|i| i.reverse_bits() >> (usize::BITS - bits))
                .collect(),
        }
    }

    /// The power of every bin up to the half rate of `input` (as long as the table).
    fn power(&self, input: &[f32], re: &mut [f32], im: &mut [f32], out: &mut [f32]) {
        let n = re.len();
        for (r, &from) in re.iter_mut().zip(&self.rev) {
            *r = input[from];
        }
        im.fill(0.0);
        let mut len = 2;
        while len <= n {
            let (half, step) = (len / 2, n / len);
            for (re, im) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
                let (ra, rb) = re.split_at_mut(half);
                let (ia, ib) = im.split_at_mut(half);
                for k in 0..half {
                    let (c, s) = (self.cos[k * step], self.sin[k * step]);
                    let (tr, ti) = (rb[k] * c - ib[k] * s, rb[k] * s + ib[k] * c);
                    (rb[k], ib[k]) = (ra[k] - tr, ia[k] - ti);
                    ra[k] += tr;
                    ia[k] += ti;
                }
            }
            len *= 2;
        }
        for (o, (r, i)) in out.iter_mut().zip(re.iter().zip(im.iter())) {
            *o = r * r + i * i;
        }
    }
}

fn mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

/// The triangle filters from 40 Hz to 10 kHz: first bin and the weights from there on.
fn mel_bank() -> Vec<(usize, Vec<f32>)> {
    let (lo, hi) = (mel(40.0), mel(10_000.0));
    let bin_hz = RATE as f32 / FRAME as f32;
    let edge = |i: usize| lo + (hi - lo) * i as f32 / (MELS + 1) as f32;
    (0..MELS)
        .map(|b| {
            let (l, m, r) = (edge(b), edge(b + 1), edge(b + 2));
            let weights: Vec<(usize, f32)> = (1..FRAME / 2)
                .filter_map(|k| {
                    let x = mel(k as f32 * bin_hz);
                    let w = ((x - l) / (m - l)).min((r - x) / (r - m));
                    (w > 0.0).then_some((k, w))
                })
                .collect();
            match weights.first() {
                Some(&(first, _)) => (first, weights.into_iter().map(|w| w.1).collect()),
                // A band narrower than one bin takes the nearest one.
                None => {
                    let hz = 700.0 * (10f32.powf(m / 2595.0) - 1.0);
                    ((hz / bin_hz).round().max(1.0) as usize, vec![1.0])
                }
            }
        })
        .collect()
}

fn mean(v: &[f32]) -> f32 {
    v.iter().sum::<f32>() / v.len().max(1) as f32
}

fn spread(v: &[f32]) -> f32 {
    let m = mean(v);
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len().max(1) as f32).sqrt()
}

/// What one frame gives.
#[derive(Default)]
struct Frames {
    ceps: Vec<[f32; CEPS]>,
    level: Vec<f32>,
    centroid: Vec<f32>,
    flat: Vec<f32>,
    low: Vec<f32>,
    flux: Vec<f32>,
    low_flux: Vec<f32>,
    chroma: [f32; 12],
    chroma_move: Vec<f32>,
}

fn frames(pcm: &[f32]) -> Frames {
    let fft = Fft::new(FRAME);
    let bank = mel_bank();
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FRAME as f32).cos())
        .collect();
    let dct: Vec<[f32; MELS]> = (1..=CEPS)
        .map(|c| std::array::from_fn(|b| (PI * c as f32 * (b as f32 + 0.5) / MELS as f32).cos()))
        .collect();
    let bin_hz = RATE as f32 / FRAME as f32;
    // The note (0 = C) of every bin between two and a half octaves below and two above the middle.
    let note: Vec<Option<usize>> = (0..FRAME / 2)
        .map(|k| {
            let hz = k as f32 * bin_hz;
            (130.0..2100.0).contains(&hz).then(|| {
                let n = 69.0 + 12.0 * (hz / 440.0).log2();
                (n.round() as i32).rem_euclid(12) as usize
            })
        })
        .collect();
    let low_bin = (160.0 / bin_hz) as usize;
    let (mut re, mut im) = (vec![0.0; FRAME], vec![0.0; FRAME]);
    let mut power = vec![0.0; FRAME / 2];
    let mut windowed = vec![0.0; FRAME];
    let mut out = Frames::default();
    let mut last: Option<[f32; MELS]>;
    let mut last_chroma = [0.0f32; 12];
    let piece = (RATE * PIECE_S) as usize;
    for part in pcm.chunks(piece) {
        // The jump from one piece to the next is no beat.
        last = None;
        for f in part.windows(FRAME).step_by(HOP) {
            for (w, (x, h)) in windowed.iter_mut().zip(f.iter().zip(&window)) {
                *w = x * h;
            }
            let rms = (f.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
            // Silence between two notes has no colour of its own.
            if rms < 1e-4 {
                out.level.push(-80.0);
                out.flux.push(0.0);
                out.low_flux.push(0.0);
                last = None;
                continue;
            }
            fft.power(&windowed, &mut re, &mut im, &mut power);
            let total: f32 = power.iter().sum::<f32>().max(1e-12);
            let bands: [f32; MELS] = std::array::from_fn(|b| {
                let (first, w) = &bank[b];
                let e: f32 = power[*first..].iter().zip(w).map(|(p, w)| p * w).sum();
                // Decibels, with a floor 70 dB under the whole frame.
                10.0 * (e / w.len() as f32 + total * 1e-7).log10()
            });
            out.ceps.push(std::array::from_fn(|c| {
                bands.iter().zip(&dct[c]).map(|(x, d)| x * d).sum::<f32>() / MELS as f32
            }));
            out.level.push(20.0 * rms.log10());
            let center: f32 = power
                .iter()
                .enumerate()
                .map(|(k, p)| k as f32 * p)
                .sum::<f32>()
                / total;
            out.centroid.push((center * bin_hz).max(20.0).log2());
            let logs = power.iter().map(|p| (p / total + 1e-10).ln()).sum::<f32>();
            let n = power.len() as f32;
            out.flat.push((logs / n).exp().mul_add(n, 1e-9).log10());
            out.low
                .push((power[..low_bin].iter().sum::<f32>() / total).sqrt());
            let (mut flux, mut low) = (0.0, 0.0);
            if let Some(l) = &last {
                for (b, (now, was)) in bands.iter().zip(l).enumerate() {
                    let up = (now - was).clamp(0.0, 30.0);
                    flux += up;
                    if b < 6 {
                        low += up;
                    }
                }
            }
            out.flux.push(flux / MELS as f32);
            out.low_flux.push(low / 6.0);
            last = Some(bands);
            let mut chroma = [0.0f32; 12];
            for (p, n) in power.iter().zip(&note) {
                if let Some(n) = n {
                    chroma[*n] += p.sqrt();
                }
            }
            let sum: f32 = chroma.iter().sum::<f32>().max(1e-9);
            let mut moved = 0.0;
            for i in 0..12 {
                chroma[i] /= sum;
                out.chroma[i] += chroma[i];
                moved += (chroma[i] - last_chroma[i]).abs();
            }
            out.chroma_move.push(moved);
            last_chroma = chroma;
        }
    }
    out
}

/// Beats per minute and how clear the pulse is (0..1), from the rises of the sound.
fn pulse(flux: &[f32]) -> (f32, f32) {
    let fps = RATE as f32 / HOP as f32;
    let m = mean(flux);
    let x: Vec<f32> = flux.iter().map(|f| f - m).collect();
    let zero: f32 = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    if zero < 1e-6 {
        return (100.0, 0.0);
    }
    let corr = |lag: usize| -> f32 {
        let n = x.len() - lag;
        x[lag..].iter().zip(&x).map(|(a, b)| a * b).sum::<f32>() / n as f32 / zero
    };
    let (from, to) = ((fps * 60.0 / 200.0) as usize, (fps * 60.0 / 50.0) as usize);
    if x.len() < to * 2 + 2 {
        return (100.0, 0.0);
    }
    let all: Vec<f32> = (from - 1..=to + 1).map(corr).collect();
    let (mut best, mut bpm) = (0.0f32, 100.0f32);
    for i in 1..all.len() - 1 {
        if all[i] < all[i - 1] || all[i] < all[i + 1] {
            continue;
        }
        let here = 60.0 * fps / (from - 1 + i) as f32;
        // People tap nearer to 120 than to 50 or 200.
        let w = (-0.5 * ((here / 120.0).log2() / 0.9).powi(2)).exp();
        if all[i] * w > best {
            best = all[i] * w;
            // The top between two steps.
            let (a, b, c) = (all[i - 1], all[i], all[i + 1]);
            let d = a - 2.0 * b + c;
            let off = if d.abs() > 1e-9 {
                0.5 * (a - c) / d
            } else {
                0.0
            };
            bpm = 60.0 * fps / ((from - 1 + i) as f32 + off);
        }
    }
    (bpm, best.clamp(0.0, 1.0))
}

/// Starts of notes and hits per second.
fn onsets(flux: &[f32]) -> f32 {
    let limit = mean(flux) + 0.7 * spread(flux);
    let mut n = 0;
    for i in 3..flux.len().saturating_sub(3) {
        let around = &flux[i - 3..=i + 3];
        if flux[i] > limit.max(0.4) && around.iter().all(|v| *v <= flux[i]) {
            n += 1;
        }
    }
    n as f32 * RATE as f32 / HOP as f32 / flux.len().max(1) as f32
}

/// Key as a place on the circle of fifths, and major (+) or minor (-).
fn key(chroma: &[f32; 12]) -> (f32, f32, f32) {
    // Weights of the steps of a scale: root, fifth and third carry it.
    const MAJOR: [f32; 12] = [5.0, 0.0, 2.5, 0.0, 4.0, 2.5, 0.0, 4.5, 0.0, 2.5, 0.0, 2.0];
    const MINOR: [f32; 12] = [5.0, 0.0, 2.5, 4.0, 0.0, 2.5, 0.0, 4.5, 2.5, 0.0, 2.5, 0.0];
    let m = mean(chroma);
    let fit = |w: &[f32; 12], root: usize| -> f32 {
        let wm = mean(w);
        let (mut a, mut b, mut c) = (0.0, 1e-9, 1e-9);
        for i in 0..12 {
            let (x, y) = (chroma[(root + i) % 12] - m, w[i] - wm);
            a += x * y;
            b += x * x;
            c += y * y;
        }
        a / (b * c).sqrt()
    };
    let top = |w: &[f32; 12]| -> (usize, f32) {
        (0..12)
            .map(|r| (r, fit(w, r)))
            .fold((0, -1.0), |b, n| if n.1 > b.1 { n } else { b })
    };
    let (major, minor) = (top(&MAJOR), top(&MINOR));
    // A minor key stands where its major relative does.
    let (root, strong) = if major.1 >= minor.1 {
        major
    } else {
        ((minor.0 + 3) % 12, minor.1)
    };
    let at = 2.0 * PI * ((root * 7) % 12) as f32 / 12.0;
    let s = strong.max(0.0);
    (at.cos() * s, at.sin() * s, major.1 - minor.1)
}

/// The numbers of a song from its decoded pieces (mono, [`RATE`], one behind the other). `None`
/// for silence and for less than two seconds of sound.
pub fn describe(pcm: &[f32]) -> Option<[f32; DIMS]> {
    let f = frames(pcm);
    if f.ceps.len() < MIN_FRAMES {
        return None;
    }
    let mut out = Vec::with_capacity(DIMS);
    let column = |c: usize| -> Vec<f32> { f.ceps.iter().map(|v| v[c]).collect() };
    let columns: Vec<Vec<f32>> = (0..CEPS).map(column).collect();
    out.extend(columns.iter().map(|c| mean(c)));
    out.extend(columns.iter().map(|c| spread(c)));
    out.extend([
        mean(&f.centroid),
        spread(&f.centroid),
        mean(&f.flat),
        spread(&f.flat),
    ]);
    let (bpm, clear) = pulse(&f.flux);
    // Half and double time are the same pulse: the tempo is a place on a circle.
    let at = 2.0 * PI * (bpm / 60.0).log2();
    out.extend([
        clear,
        at.cos() * clear,
        at.sin() * clear,
        onsets(&f.flux),
        mean(&f.flux),
        mean(&f.low_flux),
    ]);
    let mut chroma = f.chroma;
    let sum: f32 = chroma.iter().sum::<f32>().max(1e-9);
    chroma.iter_mut().for_each(|c| *c /= sum);
    let (kx, ky, mode) = key(&chroma);
    out.extend([kx, ky, mode, spread(&chroma) * 12.0, mean(&f.chroma_move)]);
    let loud: Vec<f32> = f.level.iter().copied().filter(|l| *l > -80.0).collect();
    out.extend([mean(&loud), spread(&loud), mean(&f.low)]);
    let out: [f32; DIMS] = out.try_into().ok()?;
    out.iter().all(|x| x.is_finite()).then_some(out)
}

/// Where the pieces of a song of this length begin, in seconds. A short song is one piece from its
/// start; the beginning and the end of a longer one (silence, applause) are left out.
fn starts(duration_ms: Option<i64>) -> Vec<f64> {
    let whole = f64::from(PIECE_S * PIECES);
    match duration_ms.map(|d| d as f64 / 1000.0) {
        Some(d) if d > whole + 4.0 => [0.2, 0.5, 0.8]
            .iter()
            .map(|p| (d * p - f64::from(PIECE_S) / 2.0).max(0.0))
            .collect(),
        _ => vec![0.0],
    }
}

/// Decodes the pieces of the first sound track, mono, 16 bit, to stdout. One thread: the work is
/// short, and it must not take more than one core.
pub fn build_argv(input: &Path, duration_ms: Option<i64>) -> Vec<OsString> {
    let starts = starts(duration_ms);
    let length = (PIECE_S * PIECES) / starts.len() as u32;
    let mut out: Vec<OsString> = ["-nostdin", "-v", "error"].map(Into::into).into();
    for at in &starts {
        let at = format!("{at:.3}");
        let length = length.to_string();
        out.extend(
            [
                "-protocol_whitelist",
                "file,pipe",
                "-format_whitelist",
                crate::argv::AUDIO_FORMAT_WHITELIST,
                "-threads",
                "1",
                "-ss",
                &at,
                "-t",
                &length,
                "-i",
            ]
            .map(Into::into),
        );
        out.push(input.as_os_str().to_owned());
    }
    let inputs: String = (0..starts.len()).map(|i| format!("[{i}:a:0]")).collect();
    let graph = format!("{inputs}concat=n={}:v=0:a=1[o]", starts.len());
    let rate = RATE.to_string();
    out.extend(
        [
            "-filter_complex_threads",
            "1",
            "-filter_complex",
            &graph,
            "-map",
            "[o]",
            "-ac",
            "1",
            "-ar",
            &rate,
            "-f",
            "s16le",
            "-",
        ]
        .map(Into::into),
    );
    out
}

/// The numbers of one file. Runs under `ionice -c 3` when `low_io`; stopped with `stop`, paused
/// while `pause` is set. `None` when ffmpeg fails or the file holds no sound.
pub fn measure(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    duration_ms: Option<i64>,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Option<[f32; DIMS]> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_argv(input, duration_ms));
    let most = (RATE * PIECE_S * PIECES * 2) as usize + 64 * 1024;
    let bytes = crate::keyframes::run_capped_stop(&mut cmd, LIMIT, most, Some(stop), Some(pause))?;
    let (samples, _) = bytes.as_chunks::<2>();
    let pcm: Vec<f32> = samples
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
        .collect();
    describe(&pcm)
}
