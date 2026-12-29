import { describe, expect, it } from 'vitest';
import type { DiscoverCard, Item, PersonFilms } from './api/types';
import { castRail } from './detail-rules';
import { t } from './i18n';
import { filmsOf, hereToo, nameFits, notHere, outsideCast, outsideLine, shareTitle } from './outside-person';

const card = (tmdbId: number, title: string, year = 2020, more: Partial<DiscoverCard> = {}): DiscoverCard => ({ kind: 'movie', tmdbId, title, year, inLibrary: false, ...more });
const item = (title: string, year: number, kind = 'movie') => ({ id: title, kind, title, sortTitle: title, year }) as Item;

describe('who is meant by a search', () => {
  it('whole words of the name, only the last may be unfinished', () => {
    for (const typed of ['ida nordmann', 'Nordmann Ida', 'ida nord', 'nordmann']) expect(nameFits(typed, 'Ida Nordmann')).toBe(true);
    for (const typed of ['', 'nord', 'id', 'nord ida', 'ida nordmann krimi', 'nordmannn']) expect(nameFits(typed, 'Ida Nordmann')).toBe(false);
    expect(nameFits('renée', 'Renée Müller-Lüdenscheidt')).toBe(true);
  });
});

describe('the titles of a person', () => {
  const of = (knownFor: string | null): PersonFilms => ({ person: { id: 1, name: 'x', knownFor }, cast: [card(1, 'A'), card(2, 'B')], crew: [card(3, 'C'), card(1, 'A')] });
  it('come once, what the person is known for first', () => {
    expect(filmsOf(of('Acting')).map((c) => c.tmdbId)).toEqual([1, 2, 3]);
    expect(filmsOf(of('Directing')).map((c) => c.tmdbId)).toEqual([3, 1, 2]);
    expect(filmsOf(of(null)).map((c) => c.tmdbId)).toEqual([1, 2, 3]);
  });
  it('a title that is here is not offered, also when the catalogue does not know it is here', () => {
    const own = [item('Nosferatu', 1922), item('Dark', 2017, 'series')];
    const all = [card(1, 'Nosferatu', 1923), card(2, 'Nosferatu', 1979), card(3, 'Metropolis', 1927, { inLibrary: true }), card(4, 'Dark', 2017), card(5, 'Dark', 2017, { kind: 'tv' })];
    expect(notHere(all, own).map((c) => c.tmdbId)).toEqual([2, 4]);
    expect(hereToo(all, own).map((c) => c.tmdbId)).toEqual([3]);
    expect(shareTitle(own, all)).toBe(true);
    expect(shareTitle(own, [card(2, 'Nosferatu', 1979)])).toBe(false);
  });
});

describe('the page of a title that is not here', () => {
  it('has the line of a title that is here', () => {
    expect(outsideLine('movie', 2024, { runtimeMinutes: 93, genres: ['Drama', 'Komödie', 'Krimi'] }, 0)).toMatch(/^2024 · 1 \S+ 33 \S+ · Drama, Komödie$/);
    expect(outsideLine('tv', 2024, { genres: ['Drama'] }, 2)).toBe(`2024 · ${t('{n} Staffeln', { n: 2 })} · Drama`);
    // An older engine or a Seerr says none of it: the kind stands there as before.
    expect(outsideLine('movie', 2024, {}, 0)).toBe(`2024 · ${t('Film')}`);
    expect(outsideLine('tv', null, {}, 0)).toBe(t('Serie'));
  });
  it('has its people in the order of the cast rail, one with two parts twice', () => {
    const l = castRail(outsideCast([{ id: 5, name: 'A', kind: 'actor', role: 'x' }, { id: 5, name: 'A', kind: 'director' }, { id: 6, name: 'B', kind: 'actor', profile: '/b.jpg' }]));
    expect(l.map((p) => [p.id, p.kind, p.outside, p.profile])).toEqual([['5', 'director', true, null], ['5', 'actor', true, null], ['6', 'actor', true, '/b.jpg']]);
    expect(new Set(l.map((p) => p.key)).size).toBe(3);
    expect(outsideCast(undefined)).toEqual([]);
  });
});
