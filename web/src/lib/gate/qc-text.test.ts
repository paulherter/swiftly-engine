import { describe, expect, it } from 'vitest';
import { ApiError } from '#lib/api/core';
import { initiateRetryMs } from '#lib/api/auth';
import { t } from '#lib/i18n';
import { qcStartError } from './qc-text';

describe('Quick Connect start errors', () => {
  it('names the cause for a 429 instead of "Keine Verbindung"', () => {
    const e = new ApiError('server', 'HTTP 429', '429', 1, 429);
    expect(qcStartError(e)).toBe(t('Gerade sind zu viele Anmeldecodes offen. Versuch es in ein paar Minuten noch mal.'));
    expect(qcStartError(e)).not.toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
  });
  it('says no connection only for a network error, and a plain text otherwise', () => {
    expect(qcStartError(new ApiError('offline', 'x'))).toBe(t('Keine Verbindung. Versuch es gleich noch mal.'));
    expect(qcStartError(new ApiError('server', 'HTTP 500', '500', 0, 500))).toBe(t('Der Code lässt sich gerade nicht holen.'));
  });
  it('retries quietly once after a network error, never after a 429', () => {
    expect(initiateRetryMs(new ApiError('offline', 'x'), 0)).toBe(1000);
    expect(initiateRetryMs(new ApiError('offline', 'x'), 1)).toBeNull();
    expect(initiateRetryMs(new ApiError('server', 'HTTP 429', '429', 2, 429), 0)).toBeNull();
  });
});
