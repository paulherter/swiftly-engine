import { describe, expect, it } from 'vitest';
import { settle } from './load';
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
