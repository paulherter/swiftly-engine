import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { ageText, castRail, heroPicture, infoLine, overviewHead, sharpWidth, uniqueById } from './detail-rules';
import { tones, hsb, decay, colorAt } from './image-tone';
import type { Item } from './api/types';

const it1 = (o: Partial<Item>): Item => ({ id: 'x', libraryId: 'l', kind: 'movie', title: 'T', sortTitle: 't', addedAt: 0, modifiedAt: 0, rev: 1, files: [], ...o });

describe('detail rules', () => {
  it('age text reads "ab 12" for numbers only', () => {
    expect(ageText('12')).toMatch(/12/);
    expect(ageText('FSK 12')).toBe(ageText('12'));
    expect(ageText('PG-13')).toBe('PG-13');
  });
  it('info line shows the current season and the genre', () => {
    const s = it1({ kind: 'series', year: 2024, genres: ['Game Show', 'Drama', 'X'] });
    expect(infoLine(s, { seasons: 1, season: 12 })).toMatch(/2024 · .*12 · Game Show, Drama$/);
    expect(infoLine(s, { seasons: 3 })).toMatch(/3/);
  });
  it('overview is cut at a word end only when long', () => {
    expect(overviewHead('kurz').long).toBe(false);
    const h = overviewHead('wort '.repeat(60));
    expect(h.long).toBe(true);
    expect(h.head.endsWith('… ')).toBe(true);
  });
  it('picture width steps up with the screen', () => {
    expect(sharpWidth(0.62, 1440, 1)).toBe(1280);
    expect(sharpWidth(0.62, 1440, 2)).toBe(1920);
    expect(sharpWidth(0.62, 390, 3)).toBe(1920);
  });
});

describe('image tone', () => {
  it('finds the hue and tints strongest at the top right', () => {
    const px = Array.from({ length: 100 }, () => [20, 60, 200, 255]).flat();
    const t = tones(px);
    expect(Math.abs(t[0] - 225)).toBeLessThan(12);
    expect(hsb(t, 1, 0).v).toBeGreaterThan(hsb(t, 0, 1).v);
    expect(decay(1700, 400, 1300)).toBe(0);
    const g = colorAt(t, 0.9, 0.1, 0);
    expect(Math.abs(g.r - 16 / 255)).toBeLessThan(0.003);
  });
});

describe('detail page keyed lists', () => {
  const people = [
    { id: 'p1', name: 'A', kind: 'Director' },
    { id: 'p1', name: 'A', kind: 'Actor', role: 'Hero' },
    { id: 'p1', name: 'A', kind: 'Actor', role: 'Villain' },
    { id: 'p1', name: 'A', kind: 'Actor', role: 'Villain' },
    { id: 'p2', name: 'B', kind: 'actor' }
  ];
  it('one person in several roles gets unique keys, a true duplicate is dropped', () => {
    const keys = castRail(people).map((c) => c.key);
    expect(keys).toHaveLength(4);
    expect(new Set(keys).size).toBe(4);
  });
  it('uniqueById drops a repeated id', () => {
    expect(uniqueById([{ id: 'a' }, { id: 'b' }, { id: 'a' }])).toEqual([{ id: 'a' }, { id: 'b' }]);
  });
  it('every keyed each on the item page is unique by construction', () => {
    const src = ['../routes/item/[id]/+page.svelte', 'title/Episodes.svelte', 'title/People.svelte'].map((f) => readFileSync(resolve(__dirname, f), 'utf8')).join('\n');
    const blocks = [...src.matchAll(/\{#each ([^}]*?) as ([^}]*?)\(([^)]*)\)\}/g)];
    expect(blocks.length).toBeGreaterThan(5);
    for (const [, list, , key] of blocks) {
      const ok = key === 'n' || key === 'p.key' || /^\w+\.id$/.test(key) && /uniqueById|^\[|^(cast|people|extras|similar|related|seasons)$|^c\.items$/.test(list);
      expect(ok, `${list} keyed by ${key}`).toBe(true);
    }
    // the lists behind the plain names must pass through uniqueById / castRail
    expect(src).toMatch(/cast = castRail\(/);
    expect(src).toMatch(/extras = uniqueById\(/);
    expect(src).toMatch(/similar = uniqueById\(/);
    expect(src).toMatch(/const items = uniqueById\(page\.items\)/);
    // the menu of versions and seasons is keyed by place: two versions may share an id
    expect(readFileSync(resolve(__dirname, 'parts/Menu.svelte'), 'utf8')).toMatch(/\{#each rows as r, i \(i\)\}/);
  });
});

describe('detail page pictures', () => {
  const img = { tag: 'a' };
  it('hero asks only for a picture the item has', () => {
    expect(heroPicture({ backdrop: img, primary: img })).toBe('backdrop');
    expect(heroPicture({ primary: img })).toBe('primary');
    expect(heroPicture({})).toBeNull();
    expect(heroPicture(undefined)).toBeNull();
  });
  it('hero, mood, episode rows and extras are gated by the picture tags', () => {
    const rd = (f: string) => readFileSync(resolve(__dirname, f), 'utf8');
    expect(rd('title/TitlePage.svelte')).toMatch(/\{#if picture\}[^]*<Art /);
    expect(rd('title/TitlePage.svelte')).not.toMatch(/fallback=/);
    expect(rd('title/TitlePage.svelte')).toMatch(/if \(!k\) return/);
    expect(rd('../routes/item/[id]/+page.svelte')).toMatch(/picture=\{kind && /);
    expect(rd('title/Episodes.svelte')).toMatch(/<Art has=\{hasPicture\(e\.images, 'primary'\)\}/);
    expect(rd('ui/ExtraTile.svelte')).toMatch(/<Art has=\{!!extra\.image\}/);
  });
});
