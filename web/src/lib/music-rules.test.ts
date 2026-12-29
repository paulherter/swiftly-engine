import { describe, expect, it } from 'vitest';
import { albumMeta, clock, discGroups, formatBadge, initials, lyricIndexAt, refusal, releaseDate, trackArtistLine, trackArtist, unplayableNote } from './music-rules';
import type { TrackRow } from './api/music';

const tr = (n: number, disc = 1): TrackRow => ({ id: `t${disc}${n}`, title: 'x', discNumber: disc, trackNumber: n, isFavorite: false, played: false, playCount: 0 });

describe('music rules', () => {
  it('clock', () => {
    expect(clock(0)).toBe('0:00');
    expect(clock(61_000)).toBe('1:01');
    expect(clock(3_725_000)).toBe('1:02:05');
    expect(clock(undefined)).toBe('');
    expect(clock(-5)).toBe('');
  });
  it('album meta line', () => {
    expect(albumMeta({ album: { year: 2024 }, genres: ['Indie'], trackCount: 11, totalDurationMs: 43 * 60_000 })).toMatch(/^Indie · 2024 · 11 (Titel|songs|titles) · 43/);
    expect(albumMeta({ album: {}, genres: [], trackCount: 1, totalDurationMs: 0 })).toMatch(/^1 (Titel|song|title)$/);
  });
  it('badge names the format, lossy with its rate', () => {
    expect(formatBadge({ fileId: 'f', container: 'flac', codec: 'flac', lossless: true, sizeBytes: 1, browserSupport: 'all' })).toBe('FLAC');
    expect(formatBadge({ fileId: 'f', container: 'mp3', codec: 'mp3', bitrateKbps: 320, lossless: false, sizeBytes: 1, browserSupport: 'all' })).toBe('MP3 320');
    expect(formatBadge(undefined)).toBe('');
  });
  it('shows an own artist only when it differs from the album artist', () => {
    const lichter = { id: 'ar1', name: 'Die Lichter' };
    expect(trackArtistLine({ artist: lichter, albumArtist: lichter })).toBe('');
    expect(trackArtistLine({ artist: { id: 'ar1', name: 'Die Lichter, Pola' }, albumArtist: lichter })).toBe('Die Lichter, Pola');
    expect(trackArtistLine({ artist: { id: 'a', name: 'A' } }, 'A')).toBe('');
  });
  it('the refusal is the server sentence, else a plain one that names the format', () => {
    expect(refusal({ message: 'WMA plays in no browser.' })).toBe('WMA plays in no browser.');
    expect(refusal(undefined, { format: { fileId: 'f', container: 'wma', lossless: false, sizeBytes: 1, browserSupport: 'none' } })).toContain('WMA');
    expect(unplayableNote({ format: { fileId: 'f', container: 'ape', lossless: true, sizeBytes: 1, browserSupport: 'limited' } })).toBe('');
  });
  it('initials', () => {
    expect(initials('Kammerorchester der Stadt')).toBe('K');
    expect(initials('Tamara Øst')).toBe('T');
    expect(initials('')).toBe('?');
  });
  it('discs only with more than one', () => {
    expect(discGroups([tr(1), tr(2)], 1)).toEqual([{ disc: null, tracks: [tr(1), tr(2)] }]);
    const g = discGroups([tr(1, 1), tr(1, 2), tr(2, 1)], 2);
    expect(g.map((x) => [x.disc, x.tracks.length])).toEqual([[1, 2], [2, 1]]);
  });
  it('release date', () => {
    expect(releaseDate('2024-09-13', 'de')).toBe('13. September 2024');
    expect(releaseDate('2024', 'de')).toBe('2024');
  });
});

describe('lyricIndexAt', () => {
  const starts = [1000, 5000, 5000, 9000];
  it('is -1 before the first line and with no lines', () => {
    expect(lyricIndexAt(starts, 0)).toBe(-1);
    expect(lyricIndexAt([], 5000)).toBe(-1);
  });
  it('moves on a little early', () => {
    expect(lyricIndexAt(starts, 799)).toBe(-1);
    expect(lyricIndexAt(starts, 800)).toBe(0);
    expect(lyricIndexAt(starts, 4800)).toBe(2);
    expect(lyricIndexAt(starts, 999999)).toBe(3);
  });
});

describe('track artist from the real v1 shape', () => {
  // The exact JSON crates/engine-api-swiftly music_api.rs sends: artist, albumArtist and album are { id, name } refs.
  const row = JSON.parse('{"id":"t1","title":"Morgenrot","album":{"id":"al1","name":"Violett"},"artist":{"id":"ar1","name":"Die Lichter"},"albumArtist":{"id":"ar1","name":"Die Lichter"},"discNumber":1,"trackNumber":1}');
  it('names the artist as text, never an object', () => {
    expect(trackArtist(row)).toBe('Die Lichter');
    expect(String(trackArtist(row))).not.toContain('[object');
  });
  it('falls back to the album artist, then to empty', () => {
    expect(trackArtist({ albumArtist: { id: 'x', name: 'Pola' } })).toBe('Pola');
    expect(trackArtist({})).toBe('');
  });
});
