import { describe, expect, it } from 'vitest';
import { keepShown, recall, remember, settle } from './load';
import { ApiError } from '../api/client';
import { t } from '../i18n';

describe('settle', () => {
  it('ready', async () => expect(await settle(async () => [1])).toEqual({ kind: 'ready', data: [1] }));
  it('empty', async () => expect(await settle(async () => [], (d) => d.length === 0)).toEqual({ kind: 'empty' }));
  it('offline', async () =>
    expect(await settle(async () => { throw new ApiError('offline', 'x'); })).toEqual({ kind: 'offline' }));
  it('a 404 is a missing state without retry', async () => {
    const r = await settle(async () => { throw new ApiError('server', 'not found', 'not_found'); });
    expect(r).toMatchObject({ kind: 'error', missing: true });
  });
  it('error shows a sentence for people and hides a developer note', async () => {
    expect(await settle(async () => { throw new ApiError('server', 'Dieser Name ist vergeben.'); })).toEqual({ kind: 'error', message: 'Dieser Name ist vergeben.' });
    expect(await settle(async () => { throw new ApiError('server', 'boom'); })).toEqual({ kind: 'error', message: t('Das hat nicht geklappt. Versuch es noch mal.') });
  });
});

describe('remember', () => {
  it('that there is nothing is known, too, and takes the place of what was there', () => {
    remember('x', { kind: 'ready', data: [1] });
    remember('x', { kind: 'empty' });
    expect(recall('x')).toEqual({ kind: 'empty' });
  });
  it('a failure is never kept and takes nothing away', () => {
    remember('y', { kind: 'empty' });
    remember('y', { kind: 'offline' });
    remember('y', { kind: 'error', message: 'x' });
    expect(recall('y')).toEqual({ kind: 'empty' });
  });
  it('what the server no longer has for this person goes, from the page and from here', () => {
    const shown = { kind: 'ready', data: [1] } as const;
    const gone = { kind: 'error', message: 'x', missing: true } as const;
    remember('z', shown);
    remember('z', gone);
    expect(recall('z')).toBeUndefined();
    expect(keepShown(shown, gone)).toEqual(gone);
    expect(keepShown(shown, { kind: 'error', message: 'x' }), 'a failure is not that').toEqual(shown);
    expect(keepShown(shown, { kind: 'offline' })).toEqual(shown);
  });
});
