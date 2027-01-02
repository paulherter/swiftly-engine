import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/core';
import type { ImportReport, LibrariesReport, OldLibrary } from '../api/import';
import { canLeaveOut, canTake, mapsOf, missingRoots, typedMaps, worthShowing, errorText, isPartial, looksLikeImportPath, matchedPercent, reduce, titlesMissing, unmatchedSorted, type ImportState } from './flow';

const km = (total: number, by_name: number, unmatched = 0) => ({ total, by_provider: 0, by_path: 0, by_name, by_structure: 0, unmatched });
const report = (over: Partial<ImportReport> = {}): ImportReport =>
  ({ dry_run: true, users: {} as ImportReport['users'], items: { movie: km(10, 9, 1) }, data: {} as ImportReport['data'], skipped_types: {}, unmatched: [], unmatched_total: 0, notes: [], ...over }) as ImportReport;

describe('import state machine', () => {
  it('walks check -> preview -> run -> done', () => {
    let s: ImportState = { kind: 'idle' };
    s = reduce(s, { type: 'check' });
    s = reduce(s, { type: 'previewed', report: report() });
    expect(s.kind).toBe('preview');
    s = reduce(s, { type: 'start' });
    expect(s.kind).toBe('running');
    s = reduce(s, { type: 'finished', report: report({ dry_run: false }) });
    expect(s.kind).toBe('done');
  });
  it('ignores illegal moves (double start, finish without run)', () => {
    const running: ImportState = { kind: 'running', report: report() };
    expect(reduce(running, { type: 'start' })).toBe(running);
    expect(reduce(running, { type: 'check' })).toBe(running);
    expect(reduce(running, { type: 'back' })).toBe(running);
    expect(reduce({ kind: 'idle' }, { type: 'finished', report: report() }).kind).toBe('idle');
  });
  it('keeps the preview when the real run fails, offline is its own state', () => {
    const s = reduce({ kind: 'running', report: report() }, { type: 'error', error: new ApiError('server', 'x', 'invalid_request') });
    expect(s.kind).toBe('failed');
    expect(s.kind === 'failed' && s.phase).toBe('run');
    expect(s.kind === 'failed' && s.report).toBeTruthy();
    expect(reduce({ kind: 'checking' }, { type: 'error', error: new ApiError('offline', 'down') }).kind).toBe('offline');
    expect(reduce({ kind: 'idle' }, { type: 'error', error: new Error('x') }).kind).toBe('idle');
  });
  it('retry after failure goes to checking, a failed run retries the run', () => {
    expect(reduce({ kind: 'failed', phase: 'check', message: 'x' }, { type: 'check' }).kind).toBe('checking');
    expect(reduce({ kind: 'failed', phase: 'check', message: 'x' }, { type: 'retry' }).kind).toBe('checking');
    expect(reduce({ kind: 'offline', phase: 'run', report: report() }, { type: 'retry' }).kind).toBe('running');
    expect(reduce({ kind: 'idle' }, { type: 'retry' }).kind).toBe('idle');
  });
});

const lib = (over: Partial<OldLibrary> = {}): OldLibrary => ({ source: '01', name: 'Kino', with: [], replaces: [], beside: [], holdsMore: false, kind: 'movies', language: null, roots: [{ from: '/data/a', to: '/media/a', status: 'found' }], action: 'adopt', reason: null, ...over });
const plan = (...libraries: OldLibrary[]): LibrariesReport => ({ dryRun: true, libraries, leftOut: [], settingsKnown: true, language: { language: 'de', country: 'DE', action: 'take' }, notes: [] });

describe('the old libraries come before the people', () => {
  it('walks check -> libraries -> taking -> scanning -> people', () => {
    let s: ImportState = reduce({ kind: 'idle' }, { type: 'check' });
    s = reduce(s, { type: 'libraries', plan: plan(lib()) });
    expect(s.kind).toBe('libraries');
    s = reduce(s, { type: 'take' });
    expect(reduce(s, { type: 'take' })).toBe(s);
    expect(reduce(s, { type: 'back' })).toBe(s);
    s = reduce(s, { type: 'taken' });
    expect(s.kind).toBe('scanning');
    s = reduce(s, { type: 'people' });
    expect(s.kind).toBe('checking');
    expect(reduce(s, { type: 'previewed', report: report() }).kind).toBe('preview');
  });
  it('waits for a scan that still runs, and lets the person go on without', () => {
    const s = reduce({ kind: 'checking' }, { type: 'waiting' });
    expect(s.kind).toBe('scanning');
    expect(reduce(s, { type: 'back' }).kind).toBe('idle');
    expect(reduce({ kind: 'preview', report: report() }, { type: 'waiting' }).kind).toBe('preview');
  });
  it('a library that would come over can be left out, one that can not has no switch', () => {
    expect(canLeaveOut(lib())).toBe(true);
    expect(canLeaveOut(lib({ action: 'skip', reason: 'deselected' }))).toBe(true);
    expect(canLeaveOut(lib({ action: 'skip', reason: 'inside', with: ['Filme'] }))).toBe(false);
    const gone = lib({ action: 'skip', reason: 'deselected', roots: [{ from: '/data/m', to: null, status: 'missing' }] });
    expect(missingRoots(plan(gone))).toEqual([]);
  });
  it('a failure starts over with the check, never with the real run', () => {
    const s = reduce({ kind: 'scanning' }, { type: 'error', error: new Error('x') });
    expect(s.kind === 'failed' && s.phase).toBe('check');
  });
  it('knows what to show, to ask and to hand on', () => {
    const gone = lib({ name: 'Musik', action: 'skip', reason: 'folder_missing', roots: [{ from: '/data/m', to: null, status: 'missing' }] });
    expect(worthShowing(plan(lib({ action: 'keep' })))).toBe(false);
    expect(worthShowing(plan(gone))).toBe(true);
    expect(canTake(plan(gone))).toBe(false);
    const extra = { ...plan(lib({ action: 'keep' })), leftOut: [{ name: 'Books', folder: '/media/Books' }] };
    expect(worthShowing(extra) && canTake(extra)).toBe(true);
    expect(missingRoots(plan(lib(), gone))).toEqual(['/data/m']);
    expect(mapsOf(plan(lib(), gone))).toEqual([{ from: '/data/a', to: '/media/a' }]);
    expect(typedMaps({ '/data/m': ' /media/Musik ', '/x': '' })).toEqual([{ from: '/data/m', to: '/media/Musik' }]);
  });
});

describe('report helpers', () => {
  it('percent, partial, sorting', () => {
    expect(matchedPercent(report())).toBe(90);
    expect(matchedPercent(report({ items: {} }))).toBe(100);
    expect(isPartial(report({ unmatched_total: 2 }))).toBe(true);
    const lost = (kind: string) => report({ unmatched: [{ kind, name: 'x', year: null, has_watch_data: false }], unmatched_total: 1 });
    expect(['movie', 'episode', 'collection', 'playlist', 'artist'].map((k) => titlesMissing(lost(k)))).toEqual([true, true, false, false, false]);
    const u = unmatchedSorted(report({ unmatched: [{ kind: 'movie', name: 'B', year: null, has_watch_data: false }, { kind: 'movie', name: 'A', year: 1990, has_watch_data: true }] }));
    expect(u[0].name).toBe('A');
  });
  it('error text and path check', () => {
    expect(errorText(new ApiError('server', 'jellyfin 10.10 is not supported', 'invalid_request'))).toMatch(/zu alt/);
    expect(errorText(new ApiError('server', 'x', 'not_found'))).toMatch(/noch nicht/);
    expect(looksLikeImportPath('/config/import/jellyfin.db')).toBe(true);
    expect(looksLikeImportPath('/import/jellyfin/data/jellyfin.db')).toBe(true);
    expect(looksLikeImportPath('/etc/passwd')).toBe(false);
    expect(looksLikeImportPath('/config/import/../x')).toBe(false);
  });
  it('takes what the server found itself, wherever its folder is', () => {
    const found = ['/srv/swiftly/config/import/jellyfin/data/jellyfin.db'];
    expect(looksLikeImportPath(found[0], found)).toBe(true);
    expect(looksLikeImportPath('/srv/swiftly/other.db', found)).toBe(false);
  });
});
