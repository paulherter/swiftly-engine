import { describe, expect, it } from 'vitest';
import type { Item } from './api/types';
import { canDirectPlay, clock, continueRow, episodeCode, resumeLabel, tileHref, tilePicture, type DirectSupport } from './home-rules';

const base = { libraryId: 'l', title: 'x', sortTitle: 'x', addedAt: 0, modifiedAt: 0, rev: 1 };
const file = { id: 'f', name: 'f', size: 1, container: 'mp4', videoCodec: 'h264', audioCodec: 'aac' };
const movie = (extra: Partial<Item> = {}): Item => ({ ...base, id: 'm', kind: 'movie', files: [file], year: 1927, runtimeMs: 6_000_000, ...extra });
const ep = (extra: Partial<Item> = {}): Item => ({ ...base, id: 'e', kind: 'episode', parentId: 'se', seasonNumber: 2, episodeNumber: 5, runtimeMs: 2_700_000, files: [file], ...extra });
const ud = (positionMs: number) => ({ played: false, playCount: 0, positionMs, isFavorite: false });
const h = { play: (id: string) => `/play/${id}`, item: (id: string) => `/item/${id}` };

describe('click targets', () => {
  it('Weiterschauen plays the item itself, at the resume point (no start override)', () => {
    expect(tileHref(ep(), h, { id: 's', title: 'N', rev: 1 }, 'continue')).toBe('/play/e');
    expect(tileHref(movie(), h, undefined, 'continue')).toBe('/play/m');
  });
  it('Nächste Folge opens the series page with the episode in view', () => {
    expect(tileHref(ep(), h, { id: 's', title: 'N', rev: 1 })).toBe('/item/s?ep=e');
  });
  it('an episode never gets its own page, not even without a known series', () => {
    expect(tileHref(ep(), h)).toBe('/play/e');
  });
  it('a movie or series tile opens its page', () => {
    expect(tileHref(movie(), h)).toBe('/item/m');
    expect(tileHref({ ...movie(), id: 's', kind: 'series', files: [] }, h)).toBe('/item/s');
  });
});

describe('texts', () => {
  it('resume label has the position as a clock', () => {
    expect(clock(623_000)).toBe('10:23');
    expect(clock(3_723_000)).toBe('1:02:03');
    expect(resumeLabel(movie({ userData: ud(623_000) }))).toMatch(/10:23/);
  });
  it('plain play when there is nothing to resume (under 30 s, nothing, no item)', () => {
    const plain = resumeLabel(movie());
    expect(resumeLabel(movie({ userData: ud(10_000) }))).toBe(plain);
    expect(resumeLabel(null)).toBe(plain);
    expect(plain).not.toMatch(/\d:\d/);
  });
  it('episode code and the Weiterschauen line', () => {
    expect(episodeCode(ep())).toMatch(/2 · \S5/);
    expect(continueRow(ep({ userData: ud(900_000) }))).toMatch(/2 · \S5 · \S* 30 Min\.|2 · \S5 · .*30/);
    expect(continueRow(movie({ userData: ud(600_000) }))).toMatch(/^1927 · .*1 h 30/);
  });
});

describe('Direct Play', () => {
  const all: DirectSupport = { container: () => true, video: () => true, audio: () => true };
  const none: DirectSupport = { container: () => true, video: () => false, audio: () => true };
  it('chip when container, video and audio play as they are', () => expect(canDirectPlay(file, all)).toBe(true));
  it('no chip when one codec does not play', () => expect(canDirectPlay(file, none)).toBe(false));
  it('no chip when audio does not play', () => expect(canDirectPlay(file, { ...all, audio: () => false })).toBe(false));
  it('no chip when the engine sent no codecs', () => expect(canDirectPlay({ container: 'mp4' }, all)).toBe(false));
  it('no chip without a file', () => expect(canDirectPlay(undefined, all)).toBe(false));
});

describe('tilePicture', () => {
  const poster: Item['images'] = { primary: { tag: 'p' } };
  const wide: Item['images'] = { backdrop: { tag: 'w' } };
  it('takes the picture of its shape, else the other one whole, else the sign of an own one', () => {
    expect(tilePicture({ ...poster, ...wide }, 'land')).toEqual({ kind: 'backdrop', whole: false });
    expect(tilePicture(poster, 'land')).toEqual({ kind: 'primary', whole: true });
    expect(tilePicture(poster, 'poster')).toEqual({ kind: 'primary', whole: false });
    expect(tilePicture(wide, 'poster')).toEqual({ kind: 'backdrop', whole: true });
    expect(tilePicture(undefined, 'land')).toEqual({ kind: 'backdrop', whole: false });
  });
});
