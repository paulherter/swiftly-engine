import { beforeEach, describe, expect, it, vi } from 'vitest';
import { call } from '../api/core';
import { askBelow, below, knownBelow, opening } from './detail';
import type { Person } from '../api/types';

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
  it('are forgotten once something was changed, played or deleted', async () => {
    await below('people', 'c');
    answer = async () => new Response(null, { status: 204 });
    for (const [method, path] of [['PATCH', '/user-data/x'], ['POST', '/playback/progress'], ['DELETE', '/items/x']]) {
      await askBelow('people', 'c', async () => helm);
      expect(knownBelow('people', 'c')).toEqual(helm);
      await call(method, path, {});
      expect(knownBelow('people', 'c'), path).toBeUndefined();
    }
  });
  it('are not kept when something was changed while they were on their way', async () => {
    let done = (_: Person[]) => {};
    const p = askBelow('people', 'd', () => new Promise((ok) => (done = ok)));
    answer = async () => new Response(null, { status: 204 });
    await call('PATCH', '/user-data/x', {});
    done(helm);
    expect(await p).toEqual(helm);
    expect(knownBelow('people', 'd')).toBeUndefined();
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
