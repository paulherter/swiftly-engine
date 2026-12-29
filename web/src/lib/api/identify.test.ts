import { describe, expect, it } from 'vitest';
import { candidateTitle, listChanged, LOCKABLE, locksAfter, musicTarget, pictureKinds, providerPictures, releaseLabel, searchProblem, searchWords } from './identify';
import { ApiError } from './core';
import { t } from '../i18n';

describe('musicTarget', () => {
  it('gives the identify sheet the id, the title, the year and the kind of an album', () => {
    const i = musicTarget('album', 'a1', 'OK Computer', 1997);
    expect([i.id, i.title, i.year, i.kind]).toEqual(['a1', 'OK Computer', 1997, 'album']);
  });
  it('has no year for an artist', () => {
    expect(musicTarget('artist', 'r1', 'Radiohead').year).toBeUndefined();
  });
});

describe('candidate line and problems', () => {
  it('puts a space before the year', () => {
    expect(candidateTitle({ title: 'Rich Man', year: 2025 })).toBe('Rich Man (2025)');
    expect(candidateTitle({ title: 'Rich Man' })).toBe('Rich Man');
  });
  it('labels the release type and nothing else', () => {
    expect(releaseLabel('ep')).toBe(t('EP'));
    expect(releaseLabel('other')).toBe(t('Andere'));
    expect(releaseLabel(undefined)).toBe('');
  });
  it('explains a switched-off provider', () => {
    const off = new ApiError('server', 'Filmdaten sind aus: x', 'metadata_off', 0, 409);
    expect(searchProblem(off, false)).toBe(t('Filmdaten sind aus: Ohne TMDB-Schlüssel kann Swiftly hier nicht suchen. Den Schlüssel trägst du in den Einstellungen unter Anfragen ein.'));
    expect(searchProblem(off, true)).toBe(t('Musikdaten sind aus: Die Suche über MusicBrainz ist auf diesem Server abgeschaltet.'));
    expect(searchProblem(new ApiError('server', 'x', 'rate_limited', 5, 429), false)).toBe(t('Zu viele Versuche. Warte kurz und versuch es noch mal.'));
  });
});

describe('picture types of the picker', () => {
  it('offers banner and thumb to films and series, disc only to films and albums', () => {
    expect(pictureKinds('movie')).toEqual(['primary', 'backdrop', 'logo', 'banner', 'thumb', 'disc']);
    expect(pictureKinds('series')).toEqual(['primary', 'backdrop', 'logo', 'banner', 'thumb']);
    expect(pictureKinds('series')).not.toContain('disc');
    expect(pictureKinds('album')).toContain('disc');
    expect(pictureKinds('album')).not.toContain('logo');
    expect(pictureKinds('episode')).toEqual(['primary']);
  });
  it('lists provider pictures only for poster, backdrop and logo of films and series', () => {
    expect(providerPictures('movie', 'primary')).toBe(true);
    expect(providerPictures('series', 'logo')).toBe(true);
    expect(providerPictures('movie', 'banner')).toBe(false);
    expect(providerPictures('movie', 'disc')).toBe(false);
    expect(providerPictures('album', 'primary')).toBe(false);
  });
});

describe('episode batch', () => {
  it('knows when a list change says nothing', () => {
    expect(listChanged({ add: [], remove: [] })).toBe(false);
    expect(listChanged({ add: ['x'], remove: [] })).toBe(true);
    expect(listChanged({ add: [], remove: ['y'] })).toBe(true);
  });
});

describe('what a refresh leaves alone after a save', () => {
  it('keeps what was locked and adds what was written while the switch is untouched', () => {
    expect(locksAfter(['year'], ['title', 'year'], null)).toEqual(['year', 'title']);
    expect(locksAfter([], [], null)).toEqual([]);
  });
  it('locks everything or nothing once the switch was pressed', () => {
    expect(locksAfter(['year'], ['title'], false)).toEqual([]);
    expect(new Set(locksAfter([], ['title'], true))).toEqual(new Set(LOCKABLE));
  });
});

describe('words of the title search', () => {
  it('reads a year at the end', () => {
    expect(searchWords('Metropolis 1927')).toEqual({ name: 'Metropolis', year: 1927 });
    expect(searchWords(' Metropolis (1927) ')).toEqual({ name: 'Metropolis', year: 1927 });
  });
  it('leaves a title that is a number alone', () => {
    expect(searchWords('1917')).toEqual({ name: '1917' });
    expect(searchWords('Blade Runner 3049')).toEqual({ name: 'Blade Runner 3049' });
  });
});
