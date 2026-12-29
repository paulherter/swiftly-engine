// TODO(engine-field): `imageTones: number[]` on every item (hues in degrees, strongest first). Port of the Player's
// ImageTone (Shared/ImageTone.swift) and AvComputation (swiftly-playback/src/av_computation.rs, swiftly-images/src/mood.rs).
// Until the engine sends the hues, the browser reads them from a small copy of the backdrop; the mesh maths is the same.
export const SATURATION = 0.38;
export const SATURATION_NEAR = 0.2;
export const BRIGHTNESS = 0.075;
export const BRIGHTNESS_NEAR = 0.14;
export const DROP = 1.6;
export const SPAN_RANGE = 0.34;
/** MoodReason.colorHeight / runOut (Shared/ImageMood.swift:69,74). */
export const COLOR_HEIGHT = 900;
export const RUN_OUT = 1300;
const GRAY = 16 / 255;

export type Rgb = { r: number; g: number; b: number };

/** AvComputation.tones: up to five hues of an RGBA image, weighted by squared saturation times brightness. */
export function tones(rgba: ArrayLike<number>): number[] {
  const BINS = 36;
  const bucket = new Array<number>(BINS).fill(0);
  let total = 0;
  for (let i = 0; i + 3 < rgba.length; i += 4) {
    const r = rgba[i] / 255, g = rgba[i + 1] / 255, b = rgba[i + 2] / 255;
    const up = Math.max(r, g, b), deep = Math.min(r, g, b), span = up - deep;
    if (!(span > 0.04 && up > 0.08)) continue;
    const sat = span / up;
    let h = up === r ? (g - b) / span : up === g ? 2 + (b - r) / span : 4 + (r - g) / span;
    h *= 60;
    if (h < 0) h += 360;
    const w = sat * sat * up;
    bucket[Math.min(BINS - 1, Math.floor(h / 10))] += w;
    total += w;
  }
  if (total <= 0.5) return [];
  const out: number[] = [];
  const left = [...bucket];
  for (let n = 0; n < 5; n++) {
    let c = 0, v = left[0];
    for (let i = 1; i < BINS; i++) if (v < left[i]) ((c = i), (v = left[i]));
    if (v <= total * 0.035) break;
    let x = 0, y = 0;
    for (let k = 0; k < 3; k++) {
      const f = (c + BINS + k - 1) % BINS;
      const a = ((f * 10 + 5) * Math.PI) / 180;
      x += Math.cos(a) * bucket[f];
      y += Math.sin(a) * bucket[f];
    }
    let d = (Math.atan2(y, x) * 180) / Math.PI;
    if (d < 0) d += 360;
    out.push(d);
    for (let k = 0; k < 3; k++) left[(c + BINS + k - 1) % BINS] = 0;
  }
  return out;
}

const wrap = (d: number) => (d > 180 ? d - 360 : d < -180 ? d + 360 : d);

/** AvComputation.audio_at: the hue at a run 0..1 across the hues, pulled toward the lead hue. */
export function hueAt(t: number[], run: number): number {
  if (!t.length) return 0;
  const lead = t[0];
  if (t.length <= 1) return lead;
  const damped = (h: number) => lead + wrap(h - lead) * SPAN_RANGE;
  const spot = run * (t.length - 1);
  const a = Math.max(0, Math.min(Math.floor(spot), t.length - 2));
  const f = spot - a;
  const from = damped(t[a]);
  const h = from + wrap(damped(t[a + 1]) - from) * (f * f * (3 - 2 * f));
  return h < 0 ? h + 360 : h >= 360 ? h - 360 : h;
}

/** AvComputation.hsb: strongest near the top right (where the backdrop sits). */
export function hsb(t: number[], x: number, y: number) {
  const dx = 1 - x, dy = y;
  const near = 1 - Math.min(1, Math.sqrt(dx * dx + dy * dy) / 1.414);
  return { h: hueAt(t, (x + y) / 2), s: SATURATION + SATURATION_NEAR * near, v: BRIGHTNESS + BRIGHTNESS_NEAR * near ** DROP };
}

function hsbToRgb(h: number, s: number, v: number): Rgb {
  const c = v * s, hh = h / 60, x = c * (1 - Math.abs((hh % 2) - 1)), m = v - c;
  const [r, g, b] = [[c, x, 0], [x, c, 0], [0, c, x], [0, x, c], [x, 0, c], [c, 0, x]][Math.floor(hh) % 6];
  return { r: r + m, g: g + m, b: b + m };
}

const lin = (x: number) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4);
const gam = (x: number) => (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055);
function oklab(r8: number, g8: number, b8: number): [number, number, number] {
  const r = lin(r8), g = lin(g8), b = lin(b8);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
function fromOklab(L: number, a: number, b: number): Rgb | null {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3, m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3, s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const bb = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;
  if (![r, g, bb].every((c) => c >= -0.0001 && c <= 1.0001)) return null;
  return { r: gam(Math.max(0, r)), g: gam(Math.max(0, g)), b: gam(Math.max(0, bb)) };
}

/** AvComputation.decay: 1 over the image, smootherstep to 0 over `runOut`. */
export function decay(y: number, since: number, runOut: number): number {
  if (runOut <= 0) return y < since ? 1 : 0;
  const t = Math.min(1, Math.max(0, (y - since) / runOut));
  return 1 - t * t * t * (t * (t * 6 - 15) + 10);
}

/** AvComputation.color: the mesh colour at a point, led back to the page grey in OKLab by `f`. */
export function colorAt(t: number[], x: number, y: number, f: number): Rgb {
  if (!t.length) return { r: GRAY, g: GRAY, b: GRAY };
  const p = hsb(t, x, y);
  const rgb = hsbToRgb(p.h, p.s, p.v);
  if (f >= 1) return rgb;
  const [L, a, b] = oklab(rgb.r, rgb.g, rgb.b);
  const L0 = oklab(GRAY, GRAY, GRAY)[0];
  const l = L0 + (L - L0) * f;
  return fromOklab(l, a * f, b * f) ?? { r: l, g: l, b: l };
}

/** mood.rs `mesh`: rows (y in px) x 5 columns of colours for a page `height` high whose image is `since` high. */
export function mesh(t: number[], height: number, colorHeight: number, since: number, runOut: number) {
  const COLUMNS = 5;
  const ys = [0, since * 0.5, since];
  for (let i = 1; i <= 10; i++) ys.push(since + (runOut * i) / 10);
  ys.push(height);
  return ys.map((y) => {
    const f = decay(y, since, runOut);
    return { y, colors: Array.from({ length: COLUMNS }, (_, s) => colorAt(t, s / (COLUMNS - 1), Math.min(1, y / colorHeight), f)) };
  });
}

/** A small canvas painted from the mesh (bilinear between its rows and columns), for use as a CSS background. */
export function meshImage(t: number[], height: number, since: number): string | null {
  const rows = mesh(t, height, COLOR_HEIGHT + since, since, RUN_OUT);
  const W = 48, H = 220;
  const cv = document.createElement('canvas');
  cv.width = W;
  cv.height = H;
  const ctx = cv.getContext('2d');
  if (!ctx) return null;
  const img = ctx.createImageData(W, H);
  let r = 0;
  for (let py = 0; py < H; py++) {
    const y = ((py + 0.5) / H) * height;
    while (r < rows.length - 2 && y > rows[r + 1].y) r++;
    const a = rows[r], b = rows[r + 1];
    const fy = b.y === a.y ? 0 : Math.min(1, Math.max(0, (y - a.y) / (b.y - a.y)));
    for (let px = 0; px < W; px++) {
      const fx = (px / (W - 1)) * 4, c0 = Math.min(3, Math.floor(fx)), tx = fx - c0;
      const mix = (k: 'r' | 'g' | 'b') => {
        const top = a.colors[c0][k] * (1 - tx) + a.colors[c0 + 1][k] * tx;
        const bot = b.colors[c0][k] * (1 - tx) + b.colors[c0 + 1][k] * tx;
        return Math.round(Math.min(1, Math.max(0, top * (1 - fy) + bot * fy)) * 255);
      };
      const o = (py * W + px) * 4;
      img.data[o] = mix('r');
      img.data[o + 1] = mix('g');
      img.data[o + 2] = mix('b');
      img.data[o + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
  return cv.toDataURL('image/png');
}

const known = new Map<string, Promise<number[]>>();
/** The hues of a picture, read from a small copy (48 px like ImageTone.audioOut); remembered per address. */
export function tonesOf(url: string): Promise<number[]> {
  let p = known.get(url);
  if (!p) {
    p = new Promise<number[]>((done) => {
      const im = new Image();
      im.crossOrigin = 'anonymous';
      im.onload = () => {
        try {
          const w = 48, h = Math.max(1, Math.round((48 * im.naturalHeight) / Math.max(1, im.naturalWidth)));
          const cv = document.createElement('canvas');
          cv.width = w;
          cv.height = h;
          const ctx = cv.getContext('2d', { willReadFrequently: true });
          ctx?.drawImage(im, 0, 0, w, h);
          done(ctx ? tones(ctx.getImageData(0, 0, w, h).data) : []);
        } catch {
          done([]);
        }
      };
      im.onerror = () => (known.delete(url), done([]));
      im.src = url;
    });
    known.set(url, p);
  }
  return p;
}
