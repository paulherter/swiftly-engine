import { describe, expect, it, vi } from 'vitest';
import type { RequestStateName } from './api/types';

vi.mock('./parts/ask', () => ({ ask: vi.fn(async () => false) }));
import { askedWord, maySearchAgain, mayTakeBack, sureToTakeBack, takeBackWord, whyNot } from './music-asked';
import { t } from './i18n';
import { ask } from './parts/ask';

const ALL: RequestStateName[] = ['pending', 'approved', 'processing', 'partially_available', 'available', 'declined', 'failed'];
const row = (state: RequestStateName, userId = 'me', errorCode?: string) => ({ state, userId, errorCode });

describe('a request for music', () => {
  it('has one word for each state, the one of films and series', () => {
    expect(ALL.map((state) => askedWord({ state }).text)).toEqual(['Waiting for approval', 'Searching', 'Searching', 'Partly available', 'On your server', 'Declined', 'Fetching failed']);
    expect(askedWord({ state: 'processing', progress: 41.6 }).text).toMatch(/^Being fetched · 42.?%$/);
    expect(askedWord({ state: 'processing', errorCode: 'nobody_has_it' })).toEqual({ text: 'Nothing found', tone: 'wait' });
  });
  it('is taken back by who made it until something is here', () => {
    expect(ALL.filter((s) => mayTakeBack(row(s), { id: 'me' }))).toEqual(['pending', 'approved', 'processing', 'declined', 'failed']);
    expect(ALL.filter((s) => mayTakeBack(row(s, 'other'), { id: 'me' }))).toEqual([]);
    expect(ALL.filter((s) => mayTakeBack(row(s, 'other'), { id: 'me', manage: true }))).toEqual(['pending', 'approved', 'processing', 'partially_available']);
    expect(ALL.map((s) => takeBackWord(row(s)))).toEqual(['Withdraw', 'Withdraw', 'Withdraw', 'Withdraw', 'Withdraw', 'Remove', 'Remove']);
  });
  it('asks before a download is stopped, and only then', async () => {
    expect(await sureToTakeBack(row('approved'))).toBe(true);
    expect(await sureToTakeBack(row('processing', 'me', 'nobody_has_it'))).toBe(true);
    expect(ask).not.toHaveBeenCalled();
    expect(await sureToTakeBack(row('processing'))).toBe(false);
    expect(ask).toHaveBeenCalledOnce();
  });
  it('is searched for again only by who manages, and never a single song', () => {
    const boss = { id: 'me', manage: true };
    expect(ALL.filter((s) => maySearchAgain(row(s), boss))).toEqual(['failed']);
    expect(maySearchAgain(row('processing', 'x', 'nobody_has_it'), boss)).toBe(true);
    expect(maySearchAgain(row('failed', 'me', 'no_single_songs'), boss)).toBe(false);
    expect(ALL.some((s) => maySearchAgain(row(s), { id: 'me' }))).toBe(false);
  });
  it('says why nothing comes, never only that it searches', () => {
    const none = row('processing', 'me', 'nobody_has_it');
    expect(whyNot(none)).toBe('Nobody offers this right now. The server keeps looking.');
    const live = 'Es kam nur eine andere Fassung.';
    expect(whyNot({ ...none, error: `Die Suche hat nichts Passendes gefunden. ${live}` })).toBe(`${t(live)} The server keeps looking.`);
    expect(t(live)).not.toBe(live);
    const took = 'Lidarr hat eine andere Fassung einsortiert.';
    expect(whyNot({ ...none, error: `Die Suche hat nichts Passendes gefunden. ${took}` })).toBe('Lidarr took another version.');
    expect(whyNot({ ...row('processing'), error: 'Der Download hakt: No space left' })).toMatch(/: No space left$/);
    expect(whyNot(row('processing'))).toBe('');
    expect(whyNot({ ...row('failed'), error: 'Lidarr does not know this album.' })).toBe(t('Lidarr kennt dieses Album nicht.'));
    expect(whyNot({ ...row('failed'), error: 'Das Album konnte nicht geholt werden. Ein Admin weiß Bescheid.' })).toBe('The album could not be fetched. An admin knows about it.');
    expect(whyNot({ ...row('failed'), error: 'Root folder is missing' })).toBe('Root folder is missing');
    expect(whyNot(row('failed'))).toBe('');
  });
});
