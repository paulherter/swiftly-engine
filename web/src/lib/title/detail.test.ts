import { beforeEach, describe, expect, it, vi } from 'vitest';
import { call } from '../api/core';
import { askBelow, below, goneFrom, itemPage, knownBelow, matched, opening } from './detail';
import type { Item, Person } from '../api/types';

const helm = [{ id: 'p1', name: 'Brigitte Helm', kind: 'Actor' }] as Person[];
let answer: () => Promise<Response>;
beforeEach(() => {
  vi.stubGlobal('location', { href: 'http://server.test/web/' });
  vi.stubGlobal('document', { cookie: '' });
  answer = async () => new Response(JSON.stringify({ people: helm }));
  vi.stubGlobal('fetch', () => answer());
});

describe('the rows below a title that was open before', () => {
  it('are known once they were asked for, for this title only', async () => {
    expect(knownBelow('people', 'a')).toBeUndefined();
    await below('people', 'a');
    expect(knownBelow('people', 'a')).toEqual(helm);
    expect(knownBelow('people', 'b')).toBeUndefined();
    expect(knownBelow('extras', 'a')).toBeUndefined();
  });
  it('stand until the new answer is here, also when something was changed, played or deleted', async () => {
    await below('people', 'c');
    answer = async () => new Response(null, { status: 204 });
    for (const [method, path] of [['PATCH', '/user-data/x'], ['POST', '/playback/progress'], ['DELETE', '/items/x']]) {
      await askBelow('people', 'c', async () => helm);
      expect(knownBelow('people', 'c')).toEqual(helm);
      await call(method, path, {});
      expect(knownBelow('people', 'c'), path).toEqual(helm);
    }
  });
  it('an answer that was asked for earlier does not take the place of a later one', async () => {
    let done = (_: Person[]) => {};
    const p = askBelow('people', 'd', () => new Promise((ok) => (done = ok)));
    await askBelow('people', 'd', async () => []);
    done(helm);
    expect(await p).toEqual(helm);
    expect(knownBelow('people', 'd')).toEqual([]);
  });
  it('that the server has no such row is known, no answer at all is not', async () => {
    answer = async () => new Response(JSON.stringify({ code: 'not_found', message: 'x' }), { status: 404 });
    await expect(below('extras', 'e')).rejects.toThrow();
    expect(knownBelow('extras', 'e')).toEqual([]);
    answer = async () => { throw new TypeError('offline'); };
    await expect(below('extras', 'f')).rejects.toThrow();
    expect(knownBelow('extras', 'f')).toBeUndefined();
  });
});

describe('the rows asked for ahead', () => {
  it('are asked for again when they failed, not when the server has no such row', async () => {
    answer = async () => { throw new TypeError('offline'); };
    opening('g');
    await new Promise((ok) => setTimeout(ok));
    answer = async () => new Response(JSON.stringify({ people: helm }));
    expect(await below('people', 'g')).toEqual(helm);
    let asked = 0;
    answer = async () => (asked++, new Response(JSON.stringify({ code: 'not_found', message: 'x' }), { status: 404 }));
    opening('h');
    await new Promise((ok) => setTimeout(ok));
    await expect(below('extras', 'h')).rejects.toThrow();
    // People and extras, each of them once.
    expect(asked).toBe(2);
  });
});

describe('a series', () => {
  const at = (id: string, parentId: string) => ({ id, parentId, kind: 'episode' }) as Item;
  it('stands after its head, its seasons and the season it goes on in, however long it is', async () => {
    const asked: string[] = [];
    vi.stubGlobal('fetch', async (url: string) => {
      const path = String(url).replace(/^.*\/swiftly\/v1/, '');
      asked.push(path);
      const e = at('e550', 'se9');
      const body = path.endsWith('/next') ? { episode: e, mode: 'next', season: [e] } : path.startsWith('/items?') ? { items: [{ id: 'se9', kind: 'season' }], total: 1 } : { id: 'long', kind: 'series', files: [] };
      return new Response(JSON.stringify(body));
    });
    const d = await itemPage.get('long');
    expect(d.target).toMatchObject({ mode: 'next', episode: { id: 'e550' } });
    expect(d.episodes.map((x) => x.id)).toEqual(['e550']);
    expect(asked).toHaveLength(3);
    expect(asked.filter((x) => x.includes('kind=episode'))).toEqual([]);
  });
  it('the episodes of a season that is not shown any more are not gone', () => {
    const [one, two] = [{ id: 'se1' } as Item, { id: 'se2' } as Item];
    const before = { seasons: [one, two], episodes: [at('e11', 'se1'), at('e12', 'se1')] };
    expect(goneFrom(before, { seasons: [one, two], episodes: [at('e21', 'se2')] })).toEqual([]);
    expect(goneFrom(before, { seasons: [one, two], episodes: [at('e11', 'se1')] })).toEqual(['e12']);
    expect(goneFrom(before, { seasons: [two], episodes: [at('e21', 'se2')] })).toEqual(['se1', 'e11', 'e12']);
  });
});

describe('the entry that is matched again', () => {
  const film = { id: 'a', title: 'Film', files: [{ id: 'f1', name: 'a.mkv', size: 1 }, { id: 'f2', name: 'b.mkv', size: 1, itemId: 'b' }] } as unknown as Item;
  it('is the one of the chosen version', () => {
    expect(matched(film, '').id).toBe('a');
    expect(matched(film, 'f1').id).toBe('a');
    expect(matched(film, 'f2')).toMatchObject({ id: 'b', title: 'Film' });
  });
  it('is the title itself when it has no file', () => {
    expect(matched({ ...film, files: [] }, '').id).toBe('a');
  });
});
