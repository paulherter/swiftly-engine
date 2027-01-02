import { describe, expect, it } from 'vitest';
import type { RequestRow } from './api/types';
import { arrange, arrangeHome, ARRIVED, CONTINUE, isCustom, MINE, NEXT_UP } from './home-layout';
import { t } from './i18n';
import { askedAhead, arrivals, attention, closing, underWay } from './home-wish';

const NOW = 1_000_000_000;
let n = 0;
const row = (id: string, state: RequestRow['state'], more: Partial<RequestRow> = {}): RequestRow => ({ id, kind: 'movie', state, title: id, tmdbId: ++n, createdAt: n, updatedAt: NOW - 1000 + n, seasons: [], ...more });
const ids = (l: RequestRow[]) => l.map((r) => r.id).join();

describe('what arrived', () => {
  it('only what can be played, the last arrival first, five at most', () => {
    const rows = [row('a', 'available', { itemId: 'i', updatedAt: NOW - 50 }), row('b', 'available', { itemId: 'i', updatedAt: NOW - 9 }), row('no-page', 'available'), row('part', 'partially_available', { itemId: 'i' }), row('runs', 'processing')];
    expect(ids(arrivals({ rows, closed: [], since: 1 }, NOW))).toBe('b,a');
    expect(arrivals({ rows: Array.from({ length: 9 }, (_, i) => row(`x${i}`, 'available', { itemId: 'i' })), closed: [], since: 1 }, NOW)).toHaveLength(5);
  });
  it('only news: not what was here before the first look, not what is older than two weeks, never what a Seerr brought along', () => {
    const DAY = 86_400_000;
    const at = 20 * DAY;
    const there = (id: string, updatedAt?: number, more: Partial<RequestRow> = {}) => row(id, 'available', { itemId: 'i', updatedAt, ...more });
    const rows = [there('new', at - DAY), there('edge', at - 14 * DAY + 1), there('old', at - 14 * DAY), there('undated', undefined), there('moved', at - DAY, { imported: true })];
    expect(ids(arrivals({ rows, closed: [], since: 1 }, at))).toBe('new,edge');
    expect(ids(arrivals({ rows, closed: [], since: at - 2 * DAY }, at))).toBe('new');
    expect(arrivals({ rows, closed: [], since: at }, at)).toEqual([]);
    // Closing the last one brings no older one up.
    expect(arrivals({ rows, closed: ['new', 'edge'], since: 1 }, at)).toEqual([]);
  });
  it('a closed one stays away', () => expect(ids(arrivals({ rows: [row('a', 'available', { itemId: 'i' }), row('b', 'available', { itemId: 'i' })], closed: ['a'], since: 1 }, NOW))).toBe('b'));
  it('looks at the newest twenty requests only', () => {
    const old = row('old', 'available', { itemId: 'i', createdAt: 0 });
    expect(arrivals({ rows: [old, ...Array.from({ length: 20 }, (_, i) => row(`p${i}`, 'pending'))], closed: [], since: 1 }, NOW)).toEqual([]);
  });
  it('the list of closed ones stays short and names each once', () => {
    expect(closing(['a', 'b'], 'a')).toEqual(['b', 'a']);
    const l = Array.from({ length: 64 }, (_, i) => `r${i}`);
    expect(closing(l, 'new')).toHaveLength(64);
    expect(closing(l, 'new').at(-1)).toBe('new');
  });
});

describe('what is under way', () => {
  it('loading, searched, waiting; each newest first; nothing that is over', () => {
    const rows = [row('waits1', 'pending'), row('waits2', 'pending'), row('searched', 'approved'), row('runs0', 'processing'), row('loads', 'processing', { progress: 9 }), row('held', 'approved', { error: 'Radarr' }), row('gone', 'declined'), row('bad', 'failed'), row('here', 'available', { itemId: 'i' }), row('part', 'partially_available')];
    expect(ids(underWay(rows, NOW))).toBe('loads,runs0,searched,held,waits2,waits1');
  });
  it('a title stands once, with what is furthest of it; 4K stands for itself', () => {
    const show = { kind: 'tv', tmdbId: 9000 } as const;
    const rows = [row('waits', 'pending', show), row('loads', 'processing', { ...show, progress: 9 }), row('searched', 'approved', show), row('4k', 'pending', { ...show, is4k: true }), row('film', 'approved', { tmdbId: 9000 })];
    expect(ids(underWay(rows, NOW))).toBe('loads,film,4k');
  });
  it('a fulfilled one stays until the library has it, not for ever', () => {
    const r = row('lands', 'available', { updatedAt: NOW - 1000 });
    expect(ids(underWay([r], NOW))).toBe('lands');
    expect(underWay([r], NOW + 700_000)).toEqual([]);
  });
});

describe('the line of a manager', () => {
  it('says how many of what', () => {
    expect(attention({ waiting: 3, problems: 1 })).toEqual({ text: `${t('{n} Anfragen', { n: 3 })} · ${t('{n} Problem', { n: 1 })}`, count: 4 });
    expect(attention({ waiting: 1, problems: 0 })).toEqual({ text: t('{n} Anfrage', { n: 1 }), count: 1 });
    expect(attention({ waiting: 0, problems: 2 })?.text).toBe(t('{n} Probleme', { n: 2 }));
  });
  it('is not there when nothing waits', () => expect(attention({ waiting: 0, problems: 0 })).toBeNull());
});

describe('their place on the start page', () => {
  const all = [ARRIVED, CONTINUE, NEXT_UP, MINE, 'latest:1', 'latest:2'].map((id) => ({ id, label: id }));
  const order = (saved: { id: string; hidden: boolean }[]) => arrangeHome(all, saved).map((r) => r.id);
  const on = (...l: string[]) => l.map((id) => ({ id, hidden: false }));
  it('on top, and behind what is being watched', () => {
    expect(order([])).toEqual(all.map((s) => s.id));
    expect(isCustom(arrangeHome(all, []), all)).toBe(false);
  });
  it('also when the other rows were sorted before there were any requests', () => {
    expect(order(on('latest:1', CONTINUE, NEXT_UP, 'latest:2'))).toEqual([ARRIVED, 'latest:1', CONTINUE, NEXT_UP, MINE, 'latest:2']);
    expect(arrange(all, on('latest:1')).at(-1)?.id).toBe('latest:2');
  });
  it('once placed they stay there', () => expect(order(on('latest:1', MINE, CONTINUE, NEXT_UP, ARRIVED, 'latest:2'))).toEqual(['latest:1', MINE, CONTINUE, NEXT_UP, ARRIVED, 'latest:2']));
  it('without requests nothing changes', () => expect(arrangeHome(all.filter((s) => s.id !== ARRIVED && s.id !== MINE), on(NEXT_UP, CONTINUE)).map((r) => r.id)).toEqual([NEXT_UP, CONTINUE, 'latest:1', 'latest:2']));
});

describe('the cards of what is under way', () => {
  it('one for each title, in the order of the row, with everybody who waits for it', () => {
    const rows = [row('a', 'pending', { tmdbId: 1, userId: 'u1', userName: 'Ada' }), row('b', 'pending', { tmdbId: 1, userId: 'u2', userName: 'Ben' }), row('c', 'processing', { tmdbId: 2, userId: 'u2', userName: 'Ben' }), row('d', 'declined', { tmdbId: 3 })];
    const cards = askedAhead(rows, NOW);
    expect(cards.map((c) => c.lead.tmdbId)).toEqual([2, 1]);
    expect(cards[1]!.people.map((p) => p.name).sort()).toEqual(['Ada', 'Ben']);
  });
});
