//! Invented music for tests: eight kinds of made-up sound, each in as many versions as asked for
//! (other key, tempo and colour). Nothing here comes from a recording.

use std::f32::consts::PI;

pub const RATE: u32 = 22_050;
pub const KINDS: [&str; 8] = [
    "slow piano",
    "fast drums",
    "noise",
    "voice",
    "strings",
    "club",
    "guitar",
    "organ",
];

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
    fn noise(&mut self) -> f32 {
        self.next() * 2.0 - 1.0
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[((self.next() * v.len() as f32) as usize).min(v.len() - 1)]
    }
}

const MAJOR: [f32; 7] = [0.0, 2.0, 4.0, 5.0, 7.0, 9.0, 11.0];
const MINOR: [f32; 7] = [0.0, 2.0, 3.0, 5.0, 7.0, 8.0, 10.0];

fn hz(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

/// Adds a tone with `partials` (loudness of each overtone) from `at` seconds on.
fn tone(out: &mut [f32], at: f32, len: f32, hz: f32, partials: &[f32], attack: f32, decay: f32) {
    let from = (at * RATE as f32) as usize;
    let n = (len * RATE as f32) as usize;
    for i in 0..n {
        let Some(o) = out.get_mut(from + i) else {
            break;
        };
        let t = i as f32 / RATE as f32;
        let env = (t / attack).min(1.0) * (-t * decay).exp() * ((len - t) / 0.02).min(1.0);
        for (k, p) in partials.iter().enumerate() {
            let f = hz * (k + 1) as f32;
            if f < 10_000.0 {
                *o += p * env * (-t * decay * 0.4 * k as f32).exp() * (2.0 * PI * f * t).sin();
            }
        }
    }
}

/// Adds a burst of noise; `bright` 0..1 says how much of the treble stays.
fn hit(out: &mut [f32], r: &mut Rng, at: f32, loud: f32, decay: f32, bright: f32) {
    let from = (at * RATE as f32) as usize;
    let (mut low, n) = (0.0, (5.0 / decay * RATE as f32) as usize);
    for i in 0..n {
        let Some(o) = out.get_mut(from + i) else {
            break;
        };
        let x = r.noise();
        low += 0.2 * (x - low);
        let t = i as f32 / RATE as f32;
        *o += loud * (-t * decay).exp() * (bright * (x - low) + (1.0 - bright) * low * 2.0);
    }
}

fn kick(out: &mut [f32], at: f32, loud: f32) {
    let from = (at * RATE as f32) as usize;
    let mut phase = 0.0;
    for i in 0..(0.3 * RATE as f32) as usize {
        let Some(o) = out.get_mut(from + i) else {
            break;
        };
        let t = i as f32 / RATE as f32;
        phase += 2.0 * PI * (48.0 + 110.0 * (-t * 30.0).exp()) / RATE as f32;
        *o += loud * (-t * 12.0).exp() * phase.sin();
    }
}

/// `seconds` of the kind `kind` (see [`KINDS`]) in its version `version`, mono at [`RATE`].
pub fn song(kind: usize, version: u32, seconds: f32) -> Vec<f32> {
    let mut r = Rng(0x9E37_79B9 ^ (kind as u32 * 7919 + version * 104_729 + 1));
    for _ in 0..8 {
        r.next();
    }
    let mut out = vec![0.0f32; (seconds * RATE as f32) as usize];
    let scale = if r.next() < 0.5 { &MAJOR } else { &MINOR };
    let root = 48.0 + (r.next() * 12.0).floor();
    let mut t = 0.0;
    match kind {
        0 => {
            let beat = 60.0 / r.range(56.0, 76.0);
            let soft = r.range(0.35, 0.6);
            let p: Vec<f32> = (0..8).map(|k| soft.powi(k)).collect();
            while t < seconds {
                let n = root + 12.0 + r.pick(scale);
                tone(&mut out, t, 2.5, hz(n), &p, 0.005, 1.6);
                if r.next() < 0.5 {
                    tone(&mut out, t, 3.0, hz(n - 12.0), &p, 0.005, 1.2);
                }
                t += beat * if r.next() < 0.3 { 0.5 } else { 1.0 };
            }
        }
        1 => {
            let step = 60.0 / r.range(160.0, 185.0) / 2.0;
            let bright = r.range(0.75, 0.95);
            let mut i = 0;
            while t < seconds {
                if i % 4 == 0 || r.next() < 0.15 {
                    kick(&mut out, t, 0.9);
                }
                if i % 4 == 2 {
                    hit(&mut out, &mut r, t, 0.7, 18.0, 0.5);
                }
                hit(&mut out, &mut r, t, 0.3, 50.0, bright);
                t += step;
                i += 1;
            }
        }
        2 => {
            let (bright, slow) = (r.range(0.2, 0.8), r.range(0.03, 0.15));
            let mut low = 0.0;
            for (i, o) in out.iter_mut().enumerate() {
                let x = r.noise();
                low += 0.15 * (x - low);
                let wave = 0.8 + 0.2 * (2.0 * PI * slow * i as f32 / RATE as f32).sin();
                *o = 0.3 * wave * (bright * x + (1.0 - bright) * 2.5 * low);
            }
        }
        3 => {
            // A buzzing source through the resonances of a mouth, syllable by syllable.
            const VOWELS: [[f32; 3]; 5] = [
                [730.0, 1090.0, 2440.0],
                [270.0, 2290.0, 3010.0],
                [300.0, 870.0, 2240.0],
                [530.0, 1840.0, 2480.0],
                [570.0, 840.0, 2410.0],
            ];
            let (pitch, size) = (r.range(110.0, 210.0), r.range(0.92, 1.12));
            while t < seconds {
                let len = r.range(0.14, 0.32);
                let v = r.pick(&VOWELS).map(|f| f * size);
                let f0 = pitch * r.range(0.88, 1.15);
                let p: Vec<f32> = (1..=24)
                    .map(|k| {
                        let f = f0 * k as f32;
                        v.iter()
                            .zip([1.0, 0.6, 0.3])
                            .map(|(c, a)| a / (1.0 + ((f - c) / 90.0).powi(2)))
                            .sum::<f32>()
                            + 0.01
                    })
                    .collect();
                tone(&mut out, t, len, f0, &p, 0.03, 1.0);
                if r.next() < 0.5 {
                    hit(&mut out, &mut r, t, 0.12, 40.0, 0.9);
                }
                t += len
                    + if r.next() < 0.2 {
                        r.range(0.2, 0.5)
                    } else {
                        0.03
                    };
            }
        }
        4 => {
            let p: Vec<f32> = (1..=14).map(|k| 1.0 / k as f32).collect();
            let hold = r.range(2.5, 4.5);
            while t < seconds {
                let d = (r.next() * 7.0) as usize;
                for k in [0, 2, 4] {
                    let n = root + scale[(d + k) % 7] + if d + k >= 7 { 12.0 } else { 0.0 };
                    tone(&mut out, t, hold * 1.1, hz(n), &p, 0.7, 0.05);
                    tone(&mut out, t, hold * 1.1, hz(n) * 1.004, &p, 0.8, 0.05);
                }
                t += hold;
            }
        }
        5 => {
            let beat = 60.0 / r.range(122.0, 132.0);
            let p: Vec<f32> = (1..=10).map(|k| 0.5 / k as f32).collect();
            let riff: Vec<f32> = (0..8).map(|_| *r.pick(scale)).collect();
            let mut i = 0;
            while t < seconds {
                if i % 2 == 0 {
                    kick(&mut out, t, 1.0);
                } else {
                    hit(&mut out, &mut r, t, 0.25, 25.0, 0.9);
                }
                tone(
                    &mut out,
                    t,
                    beat / 2.0,
                    hz(root - 12.0 + riff[i % 8]),
                    &p,
                    0.005,
                    6.0,
                );
                t += beat / 2.0;
                i += 1;
            }
        }
        6 => {
            let beat = 60.0 / r.range(92.0, 112.0) / 2.0;
            let p: Vec<f32> = (1..=12)
                .map(|k| 0.5 * (PI * k as f32 * 0.2).sin().abs() / (k as f32).sqrt())
                .collect();
            let (mut d, mut i) = (0, 0);
            while t < seconds {
                if i % 8 == 0 {
                    d = (r.next() * 7.0) as usize;
                }
                if i % 8 != 1 && r.next() < 0.9 {
                    for (s, k) in [0, 2, 4, 7].into_iter().enumerate() {
                        let n = root + scale[(d + k) % 7] + 12.0 * ((d + k) / 7) as f32;
                        tone(
                            &mut out,
                            t + 0.012 * s as f32,
                            beat * 1.6,
                            hz(n),
                            &p,
                            0.003,
                            4.0,
                        );
                    }
                }
                t += beat;
                i += 1;
            }
        }
        _ => {
            let beat = 60.0 / r.range(80.0, 105.0);
            let mut p = vec![0.0; 8];
            for (k, v) in [(0, 1.0), (1, 0.8), (2, 0.5), (3, 0.5), (7, 0.25)] {
                p[k] = v * r.range(0.8, 1.2);
            }
            while t < seconds {
                let n = root + 12.0 + r.pick(scale);
                tone(&mut out, t, beat, hz(n), &p, 0.01, 0.05);
                tone(&mut out, t, beat, hz(n - 5.0), &p, 0.01, 0.05);
                t += beat;
            }
        }
    }
    let top = out.iter().fold(1e-6f32, |m, x| m.max(x.abs()));
    out.iter_mut().for_each(|x| *x *= 0.8 / top);
    out
}
