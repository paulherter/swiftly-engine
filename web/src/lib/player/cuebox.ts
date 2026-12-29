// Where text subtitles go and how they look when WE draw them (an overlay over the picture, `subs/vtt.ts`), never the
// browser's own cue layout (four rounds of `cue.line` estimates broke differently in Chromium and WebKit).
// Pure geometry and parsing, so every case can be tested without a browser.
import { RAISE_PERCENT, lookVars, type SubLook, type SubPosition } from './sublook';

/** A control's vertical extent over the video element, px from the element's top. */
export type Band = { top: number; bottom: number };

export type Frame = {
  boxW: number;
  boxH: number;
  videoW: number;
  videoH: number;
  /** object-fit: cover fills the box, contain letterboxes. */
  cover?: boolean;
};

export type Rect = { left: number; top: number; width: number; height: number; bottom: number };

/** Where the picture really is inside the video element, px from the element's top left. */
export function pictureRect(f: Frame): Rect {
  const known = f.videoW > 0 && f.videoH > 0 && f.boxW > 0 && f.boxH > 0;
  const scale = known ? (f.cover ? Math.max : Math.min)(f.boxW / f.videoW, f.boxH / f.videoH) : 1;
  const width = known ? Math.min(f.videoW * scale, f.boxW) : f.boxW;
  const height = known ? Math.min(f.videoH * scale, f.boxH) : f.boxH;
  const left = Math.max(0, (f.boxW - width) / 2);
  const top = Math.max(0, (f.boxH - height) / 2);
  return { left, top, width, height, bottom: top + height };
}

/** Font share of the picture height at size "Normal". */
export const CUE_FONT_PERCENT = 5.5;
/** A readable floor (px at "Normal") for small pictures such as a phone held upright. */
export const CUE_FONT_FLOOR = 13;
/** The text is never taller than 1/14 of the picture width: big text in a narrow window must not run off. */
export const CUE_MAX_FONT_DIV = 14;
/** Gap between the last line and the picture's bottom edge, percent of the picture height. */
export const CUE_INSET_PERCENT = 4;
/** Air above the control bar and above any other control over the picture. */
export const CUE_GAP = 8;

/** The font size in px: scales with the picture height and the size choice, capped by the picture width. */
export function cueFontPx(pic: Pick<Rect, 'width' | 'height'>, scale = 1): number {
  const want = Math.max((pic.height * CUE_FONT_PERCENT) / 100, CUE_FONT_FLOOR) * scale;
  return Math.max(8, Math.min(want, pic.width / CUE_MAX_FONT_DIV));
}

/**
 * Where the cue block's bottom edge goes (px from the element's top) for a block `h` px tall. It starts at the picture's
 * bottom minus the inset ("Höher" adds 7 percent) and moves up past the control bar and every control over the picture
 * (`avoid`), taking the lowest band where the block lies on the picture and touches no control. Nothing fits: the plain
 * bottom edge. A black bar below or above the picture is never used.
 */
export function placeBlock(o: { pic: Rect; boxH: number; h: number; position: SubPosition; controlsH: number; avoid?: Band[] }): number {
  const { pic, boxH, h, position, controlsH } = o;
  const base = pic.bottom - (pic.height * (CUE_INSET_PERCENT + (position === 'raised' ? RAISE_PERCENT : 0))) / 100;
  const obstacles: Band[] = [...(o.avoid ?? [])];
  if (controlsH > 0) obstacles.push({ top: boxH - controlsH, bottom: boxH });
  const over = obstacles.filter((b) => b.bottom > pic.top && b.top < pic.bottom);
  if (!over.length) return Math.max(base, pic.top + Math.min(h, pic.height));
  const free = (e: number) => e - h >= pic.top - 0.01 && over.every((b) => e <= b.top - CUE_GAP + 0.01 || e - h >= b.bottom + CUE_GAP - 0.01);
  const edges = [base, ...over.map((b) => b.top - CUE_GAP)].filter((e) => e <= base + 0.01);
  const ok = edges.filter(free);
  return ok.length ? Math.max(...ok) : Math.max(base, pic.top + Math.min(h, pic.height));
}

/** One run of text with the three styles a cue may carry. */
export type Seg = { text: string; b: boolean; i: boolean; u: boolean };
export type CueLine = Seg[];

const ENTITY: Record<string, string> = { amp: '&', lt: '<', gt: '>', nbsp: ' ', lrm: '', rlm: '' };

/**
 * Cue text to lines of styled runs. Only <b>, <i>, <u> and line breaks survive; every other tag (voice, class, ruby,
 * timestamps) and ASS override blocks like `{\an8}` are dropped. The result is rendered with textContent, never as HTML.
 */
export function parseCueMarkup(raw: string): CueLine[] {
  const lines: CueLine[] = [[]];
  let b = 0;
  let i = 0;
  let u = 0;
  const push = (text: string) => {
    if (text) lines[lines.length - 1].push({ text, b: b > 0, i: i > 0, u: u > 0 });
  };
  const src = raw.replace(/\{\\[^}]*\}/g, '').replace(/\r\n?/g, '\n');
  const re = /<(\/?)([^>\s/]*)[^>]*>|&(amp|lt|gt|nbsp|lrm|rlm);|\n/g;
  let last = 0;
  for (let m = re.exec(src); m; m = re.exec(src)) {
    push(src.slice(last, m.index));
    last = m.index + m[0].length;
    if (m[0] === '\n') lines.push([]);
    else if (m[3]) push(ENTITY[m[3]]);
    else {
      const d = m[1] ? -1 : 1;
      const name = m[2].toLowerCase();
      if (name === 'b') b = Math.max(0, b + d);
      else if (name === 'i') i = Math.max(0, i + d);
      else if (name === 'u') u = Math.max(0, u + d);
    }
  }
  push(src.slice(last));
  while (lines.length > 1 && !lines[lines.length - 1].length) lines.pop();
  return lines;
}

/** CSS class of the overlay; the page's look rule and the module's own rule meet on it. */
export const CUEBOX_CLASS = 'swiftly-cuebox';

/** The rules every overlay needs (layout, wrapping, the app's outline of 3 percent of the letter height, fade 120 ms opacity only, reduced motion). */
export function cueboxBaseCss(): string {
  return `.${CUEBOX_CLASS} { position: absolute; overflow: visible; pointer-events: none; user-select: none; -webkit-user-select: none; }
.${CUEBOX_CLASS} > div { position: absolute; left: 0; width: 100%; box-sizing: border-box; padding: 0 4%; text-align: center; line-height: 1.3; font-family: inherit; font-weight: 500; overflow-wrap: anywhere; color: var(--sub-color, #fff); text-shadow: var(--sub-shadow, none); -webkit-text-stroke: 0.06em rgba(0, 0, 0, 0.9); paint-order: stroke fill; opacity: 0; transition: opacity 120ms ease-out; }
.${CUEBOX_CLASS} > div.on { opacity: 1; }
.${CUEBOX_CLASS} .l { display: block; }
.${CUEBOX_CLASS} .l > span { background-color: var(--sub-bg, transparent); padding: 0.05em 0.4em; -webkit-box-decoration-break: clone; box-decoration-break: clone; }
.${CUEBOX_CLASS} b { font-weight: 700; }
@media (prefers-reduced-motion: reduce) { .${CUEBOX_CLASS} > div { transition: none; } }`;
}

/** The look's values written onto the overlay (the page injects this next to the size factor). */
export function cueCss(l: SubLook, scale: number): string {
  const v = lookVars(l);
  return `.${CUEBOX_CLASS} { --sub-scale: ${scale}; --sub-color: ${v['--sub-color']}; --sub-bg: ${v['--sub-bg']}; --sub-shadow: ${v['--sub-shadow']}; }`;
}
