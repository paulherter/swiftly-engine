import { describe, expect, it } from 'vitest';
import { CUE_GAP, CUE_INSET_PERCENT, cueCss, cueFontPx, parseCueMarkup, pictureRect, placeBlock, type Band, type Frame } from './cuebox';
import { DEFAULT_LOOK } from './sublook';

const clip = { videoW: 1920, videoH: 1080 };
const frames: [string, Frame][] = [
  ['390x844', { ...clip, boxW: 390, boxH: 844 }],
  ['390x800', { ...clip, boxW: 390, boxH: 800 }],
  ['1440x900', { ...clip, boxW: 1440, boxH: 900 }],
  ['844x390 landscape', { ...clip, boxW: 844, boxH: 390 }]
];

describe('picture rect', () => {
  it('letterboxes a 16:9 picture in the middle of a portrait element', () => {
    const p = pictureRect({ ...clip, boxW: 390, boxH: 844 });
    expect(p.width).toBeCloseTo(390);
    expect(p.height).toBeCloseTo(219.375);
    expect(p.top).toBeCloseTo((844 - 219.375) / 2);
    expect(p.bottom).toBeCloseTo(p.top + p.height);
  });
  it('fills the element for cover and without a known size', () => {
    expect(pictureRect({ ...clip, boxW: 390, boxH: 844, cover: true })).toMatchObject({ top: 0, height: 844 });
    expect(pictureRect({ videoW: 0, videoH: 0, boxW: 300, boxH: 200 })).toMatchObject({ left: 0, top: 0, width: 300, height: 200 });
  });
});

describe('font size', () => {
  it('scales with picture height and the size choice, floor for phones', () => {
    const big = cueFontPx({ width: 1440, height: 810 }, 1);
    expect(big).toBeGreaterThan(cueFontPx({ width: 1440, height: 405 }, 1));
    expect(cueFontPx({ width: 1440, height: 810 }, 1.35)).toBeGreaterThan(big);
    expect(cueFontPx({ width: 390, height: 219 }, 1)).toBeGreaterThanOrEqual(13);
  });
  it('is capped by the picture width (narrow window, Groß)', () => {
    expect(cueFontPx({ width: 200, height: 2000 }, 1.35)).toBeLessThanOrEqual(200 / 14 + 1e-9);
  });
});

describe('block placement', () => {
  const blockH = (lines: number, f: number) => lines * f * 1.3;
  for (const [name, f] of frames) {
    const pic = pictureRect(f);
    for (const lines of [1, 2]) {
      it(`${name}, ${lines} line(s), controls hidden: block on the picture, near its bottom`, () => {
        const h = blockH(lines, cueFontPx(pic));
        const edge = placeBlock({ pic, boxH: f.boxH, h, position: 'bottom', controlsH: 0 });
        expect(edge - h).toBeGreaterThanOrEqual(pic.top - 0.01);
        expect(edge).toBeLessThanOrEqual(pic.bottom + 0.01);
        expect(pic.bottom - edge).toBeCloseTo((pic.height * CUE_INSET_PERCENT) / 100);
      });
      it(`${name}, ${lines} line(s), controls up: clear of the bar and the centre row, on the picture`, () => {
        const h = blockH(lines, cueFontPx(pic));
        const mid = f.boxH / 2;
        const avoid: Band[] = [{ top: mid - 40, bottom: mid + 40 }];
        const controlsH = 110;
        const edge = placeBlock({ pic, boxH: f.boxH, h, position: 'bottom', controlsH, avoid });
        const top = edge - h;
        for (const b of [...avoid, { top: f.boxH - controlsH, bottom: f.boxH }].filter((b) => b.bottom > pic.top && b.top < pic.bottom)) {
          expect(edge <= b.top + 0.01 || top >= b.bottom - 0.01).toBe(true);
        }
        expect(top).toBeGreaterThanOrEqual(pic.top - 0.01);
        expect(edge).toBeLessThanOrEqual(pic.bottom + 0.01);
      });
    }
  }
  it('a bar that only covers the black bar below the picture changes nothing', () => {
    const f = frames[0][1];
    const pic = pictureRect(f);
    const a = placeBlock({ pic, boxH: f.boxH, h: 30, position: 'bottom', controlsH: 0 });
    expect(placeBlock({ pic, boxH: f.boxH, h: 30, position: 'bottom', controlsH: 90 })).toBe(a);
  });
  it('takes the lowest free band: below the centre row when it is tall enough, else above it', () => {
    const f = frames[2][1];
    const pic = pictureRect(f);
    const mid: Band = { top: 400, bottom: 500 };
    const low = placeBlock({ pic, boxH: f.boxH, h: 60, position: 'bottom', controlsH: 0, avoid: [mid] });
    expect(low).toBeCloseTo(pic.bottom - (pic.height * CUE_INSET_PERCENT) / 100);
    const high = placeBlock({ pic, boxH: f.boxH, h: 300, position: 'bottom', controlsH: 130, avoid: [mid] });
    expect(high).toBeLessThanOrEqual(mid.top - CUE_GAP + 0.01);
  });
  it('nothing fits: the bottom of the picture, never a black bar', () => {
    const f = frames[0][1];
    const pic = pictureRect(f);
    const avoid: Band[] = [{ top: pic.top + 5, bottom: pic.bottom - 5 }];
    const edge = placeBlock({ pic, boxH: f.boxH, h: 150, position: 'bottom', controlsH: 0, avoid });
    expect(edge).toBeLessThanOrEqual(pic.bottom);
    expect(edge).toBeGreaterThan(pic.top);
  });
  it('"Höher" lifts by 7 percent of the picture height more', () => {
    const f = frames[2][1];
    const pic = pictureRect(f);
    const a = placeBlock({ pic, boxH: f.boxH, h: 40, position: 'bottom', controlsH: 0 });
    const b = placeBlock({ pic, boxH: f.boxH, h: 40, position: 'raised', controlsH: 0 });
    expect(a - b).toBeCloseTo(pic.height * 0.07);
  });
});

describe('cue markup', () => {
  const flat = (t: string) => parseCueMarkup(t).map((l) => l.map((s) => `${s.b ? 'b' : ''}${s.i ? 'i' : ''}${s.u ? 'u' : ''}:${s.text}`).join('|'));
  it('keeps b, i, u and line breaks, drops every other tag', () => {
    expect(flat('<i>Hallo</i> <b>Welt</b>\nZeile <v Bob>zwei</v> <c.red>x</c> <00:01.000>y <ruby>r<rt>t</rt></ruby>')).toEqual([
      'i:Hallo|:  |b:Welt'.replace(':  ', ': '),
      ':Zeile |:zwei|: |:x|: |:y |:r|:t'
    ]);
  });
  it('nests styles and ignores stray closers', () => {
    expect(flat('<b><i>a</i>b</b></u>c')).toEqual(['bi:a|b:b|:c']);
  });
  it('never yields markup: script and attributes become nothing, entities become text', () => {
    const l = parseCueMarkup('<script>alert(1)</script><img src=x onerror=1>A &lt;b&gt; &amp; B');
    const text = l.flat().map((s) => s.text).join('');
    expect(text).toBe('alert(1)A <b> & B');
  });
  it('drops ASS overrides and keeps a blank line inside a cue', () => {
    expect(flat('{\\an8}Oben\n\nUnten')).toEqual([':Oben', '', ':Unten']);
  });
});

describe('look rule', () => {
  it('writes the look onto the overlay without var()', () => {
    const css = cueCss({ ...DEFAULT_LOOK, colour: 'yellow' }, 1.35);
    expect(css).toContain('--sub-scale: 1.35');
    expect(css).toContain('#ffe45c');
    expect(css).toContain('rgba(0, 0, 0, 0.8)');
    expect(cueCss({ ...DEFAULT_LOOK, background: false }, 1)).toContain('--sub-bg: transparent');
  });
});
