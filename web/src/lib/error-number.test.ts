import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ApiError, numberOf } from './api/core';
import { ALREADY_REQUESTED } from './api/error-text';
import { errorPage } from './links';
import { unsupportedNumber, unsupportedReason } from './player/logic';

type Entry = { number: string; words: string[]; case?: string; page?: boolean };
const file = JSON.parse(readFileSync(new URL('../../../docs/error-codes.json', import.meta.url), 'utf8')) as { link: string; linkDe: string; codes: Entry[] };

describe('the number of an error', () => {
  it('leads to the page of the website, in the language of the page', () => {
    expect(errorPage('E511', false)).toBe(file.link.replace('{number}', 'E511'));
    expect(errorPage('E511', true)).toBe(file.linkDe.replace('{number}', 'E511'));
  });
  it('comes from the server, with whether there is a page', () => {
    const e = (number?: string, page?: boolean) => new ApiError('server', 'x', 'invalid_request', 0, 400, null, number, page);
    expect(numberOf(e('E502'))).toEqual({ id: 'E502', page: true });
    expect(numberOf(e('E612', false))).toEqual({ id: 'E612', page: false });
    expect(numberOf(e())).toBeUndefined();
    expect(numberOf(new Error('x'))).toBeUndefined();
  });
  it('is the one of the file where the browser finds the error itself', () => {
    const entry = (n?: string) => file.codes.find((c) => c.number === n);
    for (const word of ['transcoding_off', 'transcoding_not_allowed', 'video_codec_unsupported', 'audio_codec_unsupported', 'container_unsupported', 'resolution_too_high', 'hdr_unsupported']) {
      const n = unsupportedNumber(unsupportedReason([word]));
      expect(entry(n?.id)?.words, word).toContain(word);
      expect(n?.page).toBe(entry(n?.id)?.page !== false);
    }
    expect(unsupportedNumber('other')).toBeUndefined();
    expect(entry(ALREADY_REQUESTED)?.case).toBe('already_requested');
  });
});
