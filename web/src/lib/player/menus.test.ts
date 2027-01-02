import { describe, expect, it } from 'vitest';
import { buildPage, speedLabel, type MenuInput } from './menus';

const tr = (s: string) => s;
const base = (over: Partial<MenuInput> = {}): MenuInput => ({
  tab: 'subs', speed: 1, sleep: 0, fill: false, subSize: 'normal', subLook: { colour: 'white', background: true, position: 'bottom' }, subs: [], audios: [], chapters: [], sideOffer: null, versions: [], levels: [], autoLevel: null, steps: [{ id: 'limit:0', label: 'Original', detail: 'Direct Play', on: true }], qualityValue: 'Original', decimal: ',', ...over
});

describe('player menus', () => {
  it('chapter box: titled, no back, one row per chapter', () => {
    const p = buildPage('chapters', base({ chapters: [{ id: 'chapter:0', label: 'Anfang', detail: '0:00', on: true }, { id: 'chapter:1', label: 'Der Hafen', detail: '9:00', on: false }] }), tr);
    expect(p.title).toBe('Kapitel');
    expect(p.back).toBeUndefined();
    expect(p.rows).toMatchObject([{ id: 'chapter:0', on: true }, { id: 'chapter:1', on: false }]);
  });
  it('words the speeds like the Player', () => {
    expect(speedLabel(1)).toBe('Normal');
    expect(speedLabel(0.75)).toBe('0,75×');
    expect(speedLabel(2, '.')).toBe('2×');
  });
  it('subtitle list: Aus is on when no track is', () => {
    const p = buildPage('tracks', base({ subs: [{ id: 'sub:2', label: 'Deutsch', on: false }] }), tr);
    expect(p.rows[0]).toMatchObject({ id: 'sub:off', on: true });
    expect(p.rows).toHaveLength(2);
  });
  it('audio list: the tracks and the experiment, no sentence between them', () => {
    const p = buildPage('tracks', base({ tab: 'audio', audios: [{ id: 'a:1', label: 'Englisch', on: true }], sideOffer: { on: false } }), tr);
    expect(p.rows.map((r) => r.kind)).toEqual(['check', 'rule', 'check']);
  });
  it('a film in one quality has no row for it', () => {
    const ids = (m: MenuInput) => buildPage('options', m, tr).rows.map((r) => (r.kind === 'nav' ? r.id : ''));
    expect(ids(base({ oneQuality: true }))).toEqual(['speed', 'sleep', 'picture']);
  });
  it('the switch for changing stands below the qualities, and only where the automatic runs', () => {
    const levels = [{ id: 'level:a', label: '1080p', on: false }, { id: 'level:b', label: '720p', on: false }];
    const page = (m: Partial<MenuInput>) => buildPage('quality', base({ levels, autoLevel: { id: 'level:auto', label: 'Automatisch', detail: '720p', on: true }, ...m }), tr).rows;
    expect(page({ follow: true }).slice(-2)).toMatchObject([{ kind: 'rule' }, { id: 'follow', on: true }]);
    expect(page({})).toHaveLength(3);
  });
  it('options show Version only with several files', () => {
    expect(buildPage('options', base(), tr).rows.map((r) => (r.kind === 'nav' ? r.id : ''))).toEqual(['speed', 'sleep', 'picture', 'quality']);
    const v = [{ id: 'f1', label: 'A', on: true }, { id: 'f2', label: 'B', on: false }];
    expect(buildPage('options', base({ versions: v }), tr).rows).toHaveLength(5);
  });
  it('a live channel has no speed, quality or version', () => {
    const v = [{ id: 'f1', label: 'A', on: true }, { id: 'f2', label: 'B', on: false }];
    expect(buildPage('options', base({ live: true, versions: v }), tr).rows.map((r) => (r.kind === 'nav' ? r.id : ''))).toEqual(['sleep', 'picture']);
  });
  it('the sleep timer offers Aus, 15, 30 and 60 minutes', () => {
    expect(buildPage('sleep', base({ sleep: 30 }), tr).rows).toMatchObject([{ id: 'sleep:0', label: 'Aus', on: false }, { id: 'sleep:15', on: false }, { id: 'sleep:30', on: true }, { id: 'sleep:60', label: '1 Std.', on: false }]);
  });
  it('every page knows the one above it', () => {
    for (const l of ['speed', 'sleep', 'picture', 'quality', 'version'] as const) expect(buildPage(l, base(), tr).back).toBe('options');
    for (const l of ['subsize', 'subcolour', 'subbg', 'subpos'] as const) expect(buildPage(l, base(), tr).back).toBe('look');
    expect(buildPage('look', base(), tr).back).toBe('tracks');
  });
  it('quality lists the original and the steps when no ladder runs', () => {
    expect(buildPage('quality', base(), tr).rows).toMatchObject([{ kind: 'check', id: 'limit:0', label: 'Original', detail: 'Direct Play', on: true }]);
    const steps = [{ id: 'limit:0', label: 'Original', on: false }, { id: 'limit:8000', label: '8 Mbps', on: true }];
    expect(buildPage('quality', base({ steps }), tr).rows).toMatchObject(steps);
  });
  it('the subtitle size marks the chosen one', () => {
    const p = buildPage('subsize', base({ subSize: 'small' }), tr);
    expect(p.back).toBe('look');
    expect(p.rows).toMatchObject([{ id: 'subsize:small', on: true }, { id: 'subsize:normal', on: false }, { id: 'subsize:large', on: false }, { id: 'subsize:xlarge', label: 'Sehr groß', on: false }]);
  });
  it('colour, background and position mark the chosen value', () => {
    const look = { colour: 'yellow' as const, background: false, position: 'raised' as const };
    expect(buildPage('subcolour', base({ subLook: look }), tr).rows).toMatchObject([{ id: 'subcolour:white', on: false }, { id: 'subcolour:yellow', on: true }, { id: 'subcolour:grey', on: false }]);
    expect(buildPage('subbg', base({ subLook: look }), tr).rows).toMatchObject([{ id: 'subbg:none', on: false }, { id: 'subbg:shadow', on: true }, { id: 'subbg:box', on: false }]);
    expect(buildPage('subbg', base({ subLook: { ...look, background: true } }), tr).rows).toMatchObject([{ on: false }, { on: false }, { id: 'subbg:box', on: true }]);
    expect(buildPage('subbg', base({ subLook: { ...look, bare: true } }), tr).rows).toMatchObject([{ id: 'subbg:none', on: true }, { on: false }, { on: false }]);
    expect(buildPage('subpos', base({ subLook: look }), tr).rows).toMatchObject([{ id: 'subpos:bottom', on: false }, { id: 'subpos:raised', on: true }]);
  });
});
