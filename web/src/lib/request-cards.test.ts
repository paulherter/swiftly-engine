import { describe, expect, it } from 'vitest';
import type { RequestRow } from './api/types';
import { t } from './i18n';
import { askedCards, askedRows, manyPeople, seasonsText } from './request-cards';

let n = 0;
const R = (id: string, state: RequestRow['state'], seasons: number[] = [], more: Partial<RequestRow> = {}): RequestRow => ({ id, userId: 'me', userName: 'Tina', kind: 'tv', tmdbId: 1, title: 'Nordsee', state, createdAt: 1000 - ++n, seasons: seasons.map((season) => ({ season, state, episodes: 6 })), ...more });
const lines = (l: RequestRow[]) => askedCards(l)[0]!.lines.map((x) => [x.text, x.seasons]);

describe('one card for each title', () => {
  it('holds every season that was asked for, one by one or by several people', () => {
    const [card, ...rest] = askedCards([R('a', 'approved', [5]), R('b', 'available', [2, 3], { userId: 'ben', userName: 'Ben', hasAvatar: true }), R('c', 'available', [1])]);
    expect(rest).toEqual([]);
    expect(card!.lines.map((x) => [x.text, x.seasons])).toEqual([[t('wird gesucht'), [5]], [t('da'), [2, 3, 1]]]);
    expect(card!.people).toEqual([{ id: 'me', name: 'Tina', picture: false }, { id: 'ben', name: 'Ben', picture: true }]);
    expect(card!.lead.id).toBe('a');
  });
  it('4K, another title, and a film of the same number stand for themselves', () => {
    expect(askedCards([R('a', 'approved', [1]), R('b', 'approved', [1], { is4k: true }), R('c', 'approved', [], { kind: 'movie' }), R('d', 'approved', [1], { tmdbId: 2 })])).toHaveLength(4);
  });
  it('opens with what somebody has to decide on, wherever that stands in the list', () => {
    expect(askedCards([R('new', 'available', [1]), R('no', 'declined', [2]), R('bad', 'failed', [3]), R('old', 'pending', [4])])[0]!.lead.id).toBe('old');
    expect(askedCards([R('new', 'available', [1]), R('no', 'declined', [2])])[0]!.lead.id).toBe('no');
  });
  it('a declined one that was asked for again says nothing any more, one of another season does', () => {
    expect(askedCards([R('again', 'pending', [2]), R('no', 'declined', [2]), R('other', 'declined', [3])])[0]!.requests.map((r) => r.id)).toEqual(['again', 'other']);
    expect(askedCards([R('again', 'pending', [], { kind: 'movie' }), R('no', 'declined', [], { kind: 'movie' })])[0]!.requests).toHaveLength(1);
    expect(askedCards([R('no', 'declined', [2]), R('there', 'available', [2])])[0]!.requests).toHaveLength(2);
  });
  it('two requests without seasons that say the same are one line', () => {
    expect(lines([R('new', 'available', [], { kind: 'movie' }), R('old', 'available', [], { kind: 'movie' })])).toHaveLength(1);
    expect(lines([R('new', 'available'), R('old', 'available'), R('one', 'available', [2])]).map((x) => x[1])).toEqual([[], [2]]);
  });
  it('of a request that is here in part every season says its own', () => {
    const r = R('a', 'partially_available', [1, 2], { progress: 40 });
    r.seasons = [{ season: 1, state: 'available', episodes: 6 }, { season: 2, state: 'processing', episodes: 6 }];
    expect(lines([r])[1]).toEqual([t('da'), [1]]);
    expect(lines([r])[0]![1]).toEqual([2]);
  });
  it('of several seasons in one request none has the percent, and each says when it comes out', () => {
    const r = R('a', 'processing', [1, 2, 3], { progress: 80 });
    expect(lines([r])).toEqual([[t('angefragt'), [1, 2, 3]]]);
    expect(askedCards([r])[0]!.progress).toBe(0);
    const later = R('b', 'processing', [1, 2]);
    later.seasons[1]!.notOut = { on: '2099-03-04' };
    expect(lines([later])).toEqual([[t('wird gesucht'), [1]], ['from Mar 4, 2099', [2]]]);
  });
  it('shows the percent of what loads', () => {
    expect(askedCards([R('a', 'available', [1]), R('b', 'processing', [2], { progress: 62 })])[0]!.progress).toBe(62);
    expect(askedCards([R('a', 'available', [1])])[0]!.progress).toBe(0);
  });
});

describe('the two rows', () => {
  it('a title of which something waits stands once, with everything', () => {
    const d = askedRows([R('p', 'pending', [5])], [R('a', 'available', [1]), R('x', 'available', [1], { tmdbId: 2 })]);
    expect(d.waiting.map((c) => c.requests.map((r) => r.id))).toEqual([['p', 'a']]);
    expect(d.latest.map((c) => c.lead.id)).toEqual(['x']);
  });
});

describe('the words', () => {
  it('seasons in a row are one span', () => {
    expect(seasonsText([4, 1, 2, 3, 6])).toBe(t('Staffeln {n}', { n: '1–4, 6' }));
    expect(seasonsText([2, 1])).toBe(t('Staffeln {n}', { n: '1, 2' }));
    expect(seasonsText([0])).toBe(t('Specials'));
    expect(seasonsText([0, 2])).toBe(`${t('Staffel {n}', { n: 2 })}, ${t('Specials')}`);
  });
  it('names stay away while only one person asks', () => {
    expect(manyPeople([{ userId: 'me' }, {}], 'me')).toBe(false);
    expect(manyPeople([{ userId: 'me' }, { userId: 'ben' }], 'me')).toBe(true);
  });
});
