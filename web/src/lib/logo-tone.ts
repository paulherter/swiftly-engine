// Channel logos are mostly transparent pictures in any colour. A dark one disappears on the dark page, so it gets a light
// plate; every other logo stays as it is. Only the rim counts, the pixels that touch the ground: a white figure inside a
// red square is safe on any ground, a dark word beside it is not. A mean over the whole logo would miss that word.

/** Alpha from which a pixel counts as drawn (out of 255). */
const DRAWN = 8;
/** Relative luminance (0...1) below which a pixel has less than 3:1 against the dark tile. */
const LOST_ON_DARK = 0.15;
/** Relative luminance above which a pixel has less than 1.5:1 against the light plate. */
const LOST_ON_LIGHT = 0.6;
/** Share of the rim that must be lost on the dark tile before a logo gets the plate. */
const SHARE = 0.15;
/** From this drawn share the picture brings its own ground and needs no plate. */
const SOLID = 0.95;
/** Longest edge the logo is measured at. */
const EDGE = 64;

const linear = (v: number) => {
  const c = v / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};

/** Whether a logo (RGBA pixels as a canvas gives them, not premultiplied) needs a light plate on the dark page. */
export function needsPlate(rgba: ArrayLike<number>, width: number): boolean {
  const height = Math.floor(rgba.length / 4 / width);
  const drawn = (x: number, y: number) => x >= 0 && y >= 0 && x < width && y < height && rgba[(y * width + x) * 4 + 3] > DRAWN;
  let left = width;
  let right = -1;
  let top = height;
  let bottom = -1;
  let area = 0;
  let rim = 0;
  let dark = 0;
  let light = 0;
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      if (!drawn(x, y)) continue;
      area += 1;
      left = Math.min(left, x);
      right = Math.max(right, x);
      top = Math.min(top, y);
      bottom = y;
      if (drawn(x - 1, y) && drawn(x + 1, y) && drawn(x, y - 1) && drawn(x, y + 1)) continue;
      rim += 1;
      const i = (y * width + x) * 4;
      const l = 0.2126 * linear(rgba[i]) + 0.7152 * linear(rgba[i + 1]) + 0.0722 * linear(rgba[i + 2]);
      if (l < LOST_ON_DARK) dark += 1;
      else if (l > LOST_ON_LIGHT) light += 1;
    }
  }
  if (area === 0) return false;
  const solid = area / ((right - left + 1) * (bottom - top + 1)) >= SOLID;
  return !solid && dark > light && dark / rim >= SHARE;
}

/** Measures a loaded picture; one that cannot be read stays without a plate. */
export function logoNeedsPlate(img: HTMLImageElement): boolean {
  try {
    const scale = Math.min(1, EDGE / Math.max(img.naturalWidth, img.naturalHeight, 1));
    const width = Math.max(1, Math.round(img.naturalWidth * scale));
    const height = Math.max(1, Math.round(img.naturalHeight * scale));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    if (!ctx) return false;
    ctx.drawImage(img, 0, 0, width, height);
    return needsPlate(ctx.getImageData(0, 0, width, height).data, width);
  } catch {
    return false;
  }
}
