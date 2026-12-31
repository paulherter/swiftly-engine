// A picture so soft that only its colours are left, for a whole head of a page. Worked out once on a few pixels and drawn large by the
// browser: a filter over the whole width would be worked out anew while the page scrolls.
export const SOFT = { width: 64, height: 36, reach: 5 };

/** Three passes of a mean over `reach` pixels on each side, first across, then down: as good as a real blur. The edges go on as they are. */
export function soften(d: Uint8ClampedArray, width: number, height: number, reach: number): Uint8ClampedArray {
  let from = Float32Array.from(d);
  let to = new Float32Array(d.length);
  const pass = (count: number, length: number, step: number, next: number) => {
    for (let l = 0; l < count; l++)
      for (let c = 0; c < 4; c++) {
        const at = (i: number) => from[l * next + Math.max(0, Math.min(length - 1, i)) * step + c];
        let sum = 0;
        for (let i = -reach; i <= reach; i++) sum += at(i);
        for (let i = 0; i < length; i++) {
          to[l * next + i * step + c] = sum / (2 * reach + 1);
          sum += at(i + reach + 1) - at(i - reach);
        }
      }
    [from, to] = [to, from];
  };
  for (let n = 0; n < 3; n++) {
    pass(height, width, 4, width * 4);
    pass(width, height, width * 4, 4);
  }
  return Uint8ClampedArray.from(from);
}

const MOST = 60;
const known = new Map<string, string>();
/** What is known already is there at once. */
export const softKnown = (url: string): string => known.get(url) ?? '';

/** The address of the soft picture; empty when `url` is no picture that can be read. */
export function softOf(url: string): Promise<string> {
  const had = known.get(url);
  if (had) return Promise.resolve(had);
  return new Promise((done) => {
    const im = new Image();
    im.crossOrigin = 'anonymous';
    im.onerror = () => done('');
    im.onload = () => {
      try {
        const { width: w, height: h, reach } = SOFT;
        const cv = document.createElement('canvas');
        [cv.width, cv.height] = [w, h];
        const ctx = cv.getContext('2d', { willReadFrequently: true });
        if (!ctx) return done('');
        // Filled like a cover; of a portrait the upper part, where the face is.
        const s = Math.max(w / im.naturalWidth, h / im.naturalHeight);
        ctx.drawImage(im, (w - im.naturalWidth * s) / 2, (h - im.naturalHeight * s) * 0.3, im.naturalWidth * s, im.naturalHeight * s);
        const px = ctx.getImageData(0, 0, w, h);
        px.data.set(soften(px.data, w, h, reach));
        ctx.putImageData(px, 0, 0);
        const made = cv.toDataURL('image/png');
        known.set(url, made);
        if (known.size > MOST) known.delete(known.keys().next().value as string);
        done(made);
      } catch {
        done('');
      }
    };
    im.src = url;
  });
}
