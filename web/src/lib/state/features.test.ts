import { describe, expect, it, vi } from 'vitest';
import { features, HIDDEN_FEATURES } from './features.svelte';

describe('hidden features', () => {
  it('are off until the server lists them', () => {
    features.set([]);
    for (const n of HIDDEN_FEATURES) expect(features.on(n)).toBe(false);
  });
  it('turn on exactly the listed names', () => {
    features.set(['livetv', 'scrobbling', 'books']);
    expect(features.on('scrobbling')).toBe(true);
    expect(features.on('books')).toBe(true);
    expect(features.on('optimized-versions')).toBe(false);
    features.set([]);
  });
});

describe('the music switch of the server', () => {
  it('is what the server says, and the flag of a person never stands without it', async () => {
    vi.stubGlobal('sessionStorage', { getItem: (k: string) => (k === 'swiftly.music' ? '1:1' : null), setItem: () => {} });
    const { musicFlag } = await import('./music.svelte');
    features.set(['music-requests']);
    expect([features.music, features.musicPages]).toEqual([true, false]);
    expect([musicFlag.available, musicFlag.pages, musicFlag.wish]).toEqual([true, false, true]);
    features.set(['music-requests', 'music-pages']);
    expect(features.musicPages).toBe(true);
    expect([musicFlag.available, musicFlag.pages, musicFlag.wish]).toEqual([true, true, true]);
    // One's own music never needs the switch, asking for more does.
    features.set(['music-api', 'music-import', 'music-pages']);
    expect([features.music, features.musicPages]).toEqual([false, true]);
    expect([musicFlag.available, musicFlag.pages, musicFlag.wish]).toEqual([true, true, false]);
    features.set([]);
    vi.unstubAllGlobals();
  });
});
