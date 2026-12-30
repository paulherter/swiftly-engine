import { describe, expect, it, vi } from 'vitest';
import { LANGUAGES, choices, addFolder, addPicked, browseLoaded, canChoose, entryFor, upTarget, canSave, chosen, defaultLocale, foldersOf, fromDetected, keepStep, keptStep, nextStep, prevStep, remove, setKind, stepNumber, toggle, unticked } from './wizard';

const d = [
  { path: '/media/Filme', name: 'Filme', kind: 'movies' as const, videoCount: 12, readable: true },
  { path: '/media/Serien', name: 'Serien', kind: 'shows' as const, videoCount: 0, readable: true },
  { path: '/media/Gesperrt', name: 'Gesperrt', kind: 'movies' as const, videoCount: 5, readable: false }
];

describe('the step kept for a reload', () => {
  it('is read back, forgotten at the end, and only a real step counts', () => {
    const kept = new Map<string, string>();
    vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
    expect(keptStep()).toBeNull();
    keepStep('language');
    expect(keptStep()).toBe('language');
    kept.set('swiftly.setupStep', 'account');
    expect(keptStep()).toBeNull();
    keepStep('libraries');
    keepStep(null);
    expect(kept.size).toBe(0);
    vi.unstubAllGlobals();
  });
  it('a browser without storage starts at the first step', () => {
    vi.stubGlobal('localStorage', { getItem: () => { throw new Error('denied'); }, setItem: () => { throw new Error('denied'); } });
    expect(() => keepStep('language')).not.toThrow();
    expect(keptStep()).toBeNull();
    vi.unstubAllGlobals();
  });
});

describe('steps', () => {
  it('numbers start at 2 and stay inside', () => {
    expect(stepNumber('import')).toBe(2);
    expect(stepNumber('done')).toBe(5);
    expect(nextStep('done')).toBe('done');
    expect(prevStep('import')).toBe('import');
    expect(nextStep('import')).toBe('libraries');
    expect(nextStep('language')).toBe('done');
  });
  it('offers a folder the old server did not show without ticking it', () => {
    const books = { path: '/media/Books', name: 'Books', kind: 'books' as const, videoCount: 4, readable: true, leftOut: true };
    const s = fromDetected([books]);
    expect(foldersOf(s)[0].included).toBe(false);
    expect(chosen(toggle(s, '/media/Books'))).toHaveLength(1);
  });
  it('offers a language the old server brought even when it is not on the list', () => {
    expect(choices(LANGUAGES, 'pl')[0]).toBe('pl');
    expect(choices(LANGUAGES, 'de')).toEqual([...LANGUAGES]);
  });
});

describe('libraries', () => {
  it('ticks only readable folders with videos', () => {
    const s = fromDetected(d);
    expect(chosen(s).map((c) => c.name)).toEqual(['Filme']);
  });
  it('names what was offered and unticked, but no empty, unreadable or added folder', () => {
    const f = (name: string, more = {}) => ({ path: `/media/${name}`, name, kind: 'movies' as const, videoCount: 3, readable: true, ...more });
    let s = fromDetected([f('Filme'), f('sort'), f('leer', { videoCount: 0 }), f('Privat', { readable: false })]);
    expect(unticked(s)).toEqual([]);
    s = toggle(s, '/media/sort');
    expect(unticked(s)).toEqual(['/media/sort']);
    const r = addFolder(s, '/media/mehr');
    expect(r.ok && unticked(toggle(r.state, '/media/mehr'))).toEqual(['/media/sort']);
  });
  it('no folders is the empty state, add still works', () => {
    const s = fromDetected([]);
    expect(s.kind).toBe('empty');
    const r = addFolder(s, '/media/Neu/');
    expect(r.ok && r.state.kind).toBe('list');
  });
  it('refuses unreadable toggles, relative paths, wrong roots, duplicates', () => {
    const s = fromDetected(d);
    expect(foldersOf(toggle(s, '/media/Gesperrt')).find((f) => f.path === '/media/Gesperrt')?.included).toBe(false);
    expect(addFolder(s, 'media/x')).toEqual({ ok: false, reason: 'relative' });
    expect(addFolder(s, '/home/alex')).toEqual({ ok: false, reason: 'root' });
    expect(addFolder(s, '/')).toEqual({ ok: false, reason: 'root' });
    expect(addFolder(s, '/media/Filme')).toEqual({ ok: false, reason: 'duplicate' });
  });
  it('remove last folder goes back to empty; kind and canSave', () => {
    let s = fromDetected(d.slice(0, 1));
    expect(canSave(s)).toBe(true);
    s = setKind(s, '/media/Filme', 'music');
    expect(chosen(s)[0].kind).toBe('music');
    s = setKind(s, '/media/Filme', 'books');
    expect(chosen(s)[0].kind).toBe('books');
    s = toggle(s, '/media/Filme');
    expect(canSave(s)).toBe(false);
    expect(remove(s, '/media/Filme').kind).toBe('empty');
  });
  it('does not edit while saving or detecting', () => {
    const saving = { kind: 'saving' as const, folders: foldersOf(fromDetected(d)) };
    expect(toggle(saving, '/media/Filme')).toBe(saving);
    expect(toggle({ kind: 'detecting' }, 'x')).toEqual({ kind: 'detecting' });
  });
});

describe('locale', () => {
  it('reads the browser language', () => {
    expect(defaultLocale('de-AT')).toEqual({ language: 'de', country: 'AT' });
    expect(defaultLocale('de')).toEqual({ language: 'de', country: 'DE' });
    expect(defaultLocale('en')).toEqual({ language: 'en', country: 'US' });
    expect(defaultLocale(undefined)).toEqual({ language: 'en', country: 'US' });
    expect(defaultLocale('')).toEqual({ language: 'en', country: 'US' });
  });
  it('keeps a language the pickers do not offer, and shows it in them', () => {
    expect(defaultLocale('ja-JP')).toEqual({ language: 'ja', country: 'JP' });
    expect(defaultLocale('zh-Hant-TW')).toEqual({ language: 'zh', country: 'TW' });
    expect(defaultLocale('pl')).toEqual({ language: 'pl', country: '' });
    expect(choices(LANGUAGES, defaultLocale('pl').language)[0]).toBe('pl');
  });
});

describe('resume after a reload', () => {
  it('account when the server has no admin', () => {
    expect(entryFor({ setupRequired: true }, false)).toBe('account');
  });
  it('resumes at step 2 for the signed-in admin while setup is pending', () => {
    expect(entryFor({ setupRequired: false, setupPending: true }, true)).toBe('resume');
  });
  it('sign-in when pending but nobody is signed in, or when setup is finished', () => {
    expect(entryFor({ setupRequired: false, setupPending: true }, false)).toBe('login');
    expect(entryFor({ setupRequired: false, setupPending: false }, true)).toBe('login');
    expect(entryFor({ setupRequired: false }, true)).toBe('login');
  });
});

describe('folder picker', () => {
  const roots = { path: null, parent: null, entries: [{ name: 'media', path: '/media', readable: true }] };
  const inMedia = { path: '/media', parent: null, entries: [] };
  it('empty folder is its own state, roots list is a list', () => {
    expect(browseLoaded(roots).kind).toBe('list');
    expect(browseLoaded(inMedia).kind).toBe('empty');
  });
  it('up goes to the parent, from the root list nowhere', () => {
    expect(upTarget(roots)).toBeUndefined();
    expect(upTarget(inMedia)).toBeNull();
    expect(upTarget({ path: '/media/a', parent: '/media', entries: [] })).toBe('/media');
  });
  it('choose needs a real folder that is not in the list yet', () => {
    const s = fromDetected(d);
    expect(canChoose(browseLoaded(roots), s)).toBe(false);
    expect(canChoose(browseLoaded(inMedia), s)).toBe(true);
    expect(canChoose(browseLoaded({ ...inMedia, path: '/media/Filme' }), s)).toBe(false);
  });
  it('picked folders are added once', () => {
    const s = fromDetected([]);
    const r = addPicked(s, '/media/Neu');
    expect(r.ok && foldersOf(r.state)[0]).toMatchObject({ name: 'Neu', added: true, included: true });
    expect(r.ok && addPicked(r.state, '/media/Neu')).toEqual({ ok: false, reason: 'duplicate' });
  });
});
