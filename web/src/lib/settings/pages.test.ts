import { existsSync, readdirSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';

const who = vi.hoisted(() => ({ user: { isAdmin: true } as { isAdmin: boolean } | null }));
vi.mock('../state/session.svelte', () => ({ session: who }));
vi.mock('../state/music.svelte', () => ({ musicFlag: { available: false, pages: false } }));
vi.mock('../state/features.svelte', () => ({ features: { ready: true, on: () => false } }));
const { allPages, findRows, movedTo, OLD_PAGES, pageOf, visiblePages } = await import('./pages');

const ROUTES = 'src/routes/settings';
const folders = (at = ''): string[] =>
  readdirSync(`${ROUTES}/${at}`, { withFileTypes: true })
    .filter((d) => d.isDirectory())
    .flatMap((d) => [`${at}${d.name}`, ...folders(`${at}${d.name}/`)])
    .filter((f) => existsSync(`${ROUTES}/${f}/+page.svelte`));

describe('the pages of the settings', () => {
  it('has a place for every address of before', () => {
    expect(OLD_PAGES).toHaveLength(17);
    for (const old of OLD_PAGES) expect(existsSync(`${ROUTES}${movedTo(old).slice('/settings'.length)}/+page.svelte`), old).toBe(true);
    expect(movedTo('people/abc')).toBe('/settings/people/abc');
    expect(movedTo('something/else')).toBe('/settings/overview');
  });
  it('knows every page there is, and no other', () => {
    for (const f of folders()) expect(pageOf(`/settings/${f}`)?.path, f).toBe(f.includes('[') ? f.slice(0, f.indexOf('/[')) : f);
    for (const p of allPages()) expect(existsSync(`${ROUTES}/${p.path}/+page.svelte`), p.path).toBe(true);
  });
  it('shows and finds nothing of the server for a person without the right', () => {
    who.user = { isAdmin: true };
    for (const p of visiblePages()) expect(findRows(p.title).map((f) => f.path), p.path).toContain(p.path);
    who.user = { isAdmin: false };
    expect(visiblePages().filter((p) => p.server)).toEqual([]);
    for (const p of allPages().filter((x) => x.server)) expect(findRows(p.title).filter((f) => f.path === p.path), p.path).toEqual([]);
  });
  it('opens Lidarr while it is switched off, but the search does not name it', () => {
    who.user = { isAdmin: true };
    const pages = visiblePages().map((p) => (p.path === 'requests/lidarr' ? { ...p, found: false } : p));
    expect(pages.map((p) => p.path)).toContain('requests/lidarr');
    expect(findRows('Lidarr', pages)).toEqual([]);
  });
  it('puts names that start with the words first', () => {
    const page = (path: string, title: string, rows: string[]) => ({ path, title, rows });
    const l = [page('a', 'Wiedergabe', ['Beim Ton', 'Ton-Wahl merken']), page('a/b', 'Aussehen', ['Größe'])];
    expect(findRows('ton', l).map((f) => f.title)).toEqual(['Ton-Wahl merken', 'Beim Ton']);
    expect(findRows('größe', l)).toEqual([{ title: 'Größe', sub: 'Wiedergabe · Aussehen', path: 'a/b', row: true }]);
    expect(findRows('  ', l)).toEqual([]);
  });
});
