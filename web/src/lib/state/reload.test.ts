import { expect, it, vi } from 'vitest';
import { Reload } from './reload';
import type { UserData } from '../api/types';

const tab = () => {
  const m = new Map<string, string>();
  return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
};
const page = (who: string | (() => string), t: ReturnType<typeof tab>, anew = true) => new Reload(typeof who === 'string' ? () => who : who, t, anew);

it('what stood there stands there again after the reload, once', () => {
  const t = tab();
  const a = page('ada', t);
  expect(a.keeps('pages', 2, () => [['old', 1], ['home', { rows: [1] }], ['item:1', { title: 'x' }]])).toEqual([]);
  a.save();
  expect(page('ada', t).keeps('pages', 2, () => [])).toEqual([['home', { rows: [1] }], ['item:1', { title: 'x' }]]);
  expect(page('ada', t).keeps('pages', 2, () => []), 'used up').toEqual([]);
});

it('nobody gets the pages of somebody else, and nothing stays behind', () => {
  const t = tab();
  const a = page('ada', t);
  a.keeps('pages', 2, () => [['home', 'of ada']]);
  a.save();
  expect(page('bob', t).keeps('pages', 2, () => [])).toEqual([]);
  expect(t.m.size).toBe(0);
});

it('writes nothing down once another person, or nobody, is signed in', () => {
  for (const next of ['bob', '']) {
    const t = tab();
    let who = 'ada';
    const a = page(() => who, t);
    a.keeps('pages', 2, () => [['home', 'of ada']]);
    who = next;
    a.save();
    expect(t.m.size, next || 'nobody').toBe(0);
  }
});

it('a page opened by nobody belongs to who signs in on it, and to nobody after them', () => {
  for (const [last, kept] of [['ada', 1], ['bob', 0]] as const) {
    const t = tab();
    let who = '';
    const a = page(() => who, t);
    a.keeps('pages', 2, () => [['home', 'of ada']]);
    who = 'ada';
    a.signedIn();
    who = last;
    // A second sign-in on the same page does not make it theirs.
    a.signedIn();
    a.save();
    expect(t.m.size, last).toBe(kept);
  }
});

it('counts for a reload only: not for a tab that was opened again, not after a minute', () => {
  const t = tab();
  const write = () => {
    const a = page('ada', t);
    a.keeps('pages', 2, () => [['home', 1]]);
    a.save();
  };
  write();
  expect(page('ada', t, false).keeps('pages', 2, () => [])).toEqual([]);
  write();
  vi.useFakeTimers({ now: Date.now() + 61_000 });
  expect(page('ada', t).keeps('pages', 2, () => [])).toEqual([]);
  vi.useRealTimers();
});

it('a heart given since the page was read is kept with the title', () => {
  const t = tab();
  const a = page('ada', t);
  a.now = (id) => (id === 'm1' ? ({ isFavorite: true } as UserData) : undefined);
  a.keeps('pages', 2, () => [['home', { items: [{ id: 'm1', kind: 'movie' }, { id: 'm2', kind: 'movie' }] }]]);
  a.save();
  expect(page('ada', t).keeps('pages', 2, () => [])).toEqual([['home', { items: [{ id: 'm1', kind: 'movie', userData: { isFavorite: true } }, { id: 'm2', kind: 'movie' }] }]]);
});

it('what is too long is left out, with everything older', () => {
  const t = tab();
  const a = page('ada', t);
  a.keeps('pages', 9, () => [['a', 1], ['wall', 'x'.repeat(2_000_000)], ['b', 2]]);
  a.save();
  expect(page('ada', t).keeps('pages', 9, () => [])).toEqual([['b', 2]]);
});

it('a full or missing store is no error', () => {
  const full = { ...tab(), setItem: () => { throw new Error('quota'); } };
  const a = new Reload(() => 'ada', full, true);
  a.keeps('pages', 1, () => [['a', 1]]);
  expect(() => a.save()).not.toThrow();
  expect(() => new Reload(() => 'ada', null, true).save()).not.toThrow();
});
