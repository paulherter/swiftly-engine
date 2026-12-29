import { t } from '../i18n';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createLiveSearch, type SearchView } from './live-search';
import { ApiError } from '../api/client';

type Call = { text: string; signal: AbortSignal; ok: (d: string[]) => void; fail: (e: unknown) => void };

function setup(delay = 200) {
  const calls: Call[] = [];
  const views: SearchView<string[]>[] = [];
  const pauses: string[] = [];
  const s = createLiveSearch<string[]>({
    delay,
    run: (text, signal) => new Promise((ok, fail) => calls.push({ text, signal, ok, fail })),
    isEmpty: (d) => d.length === 0,
    onView: (v) => views.push(v),
    onPause: (t) => pauses.push(t)
  });
  return { s, calls, views, pauses, last: () => views[views.length - 1] };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('live search', () => {
  it('waits for the pause and asks once for a burst of letters', () => {
    const { s, calls, pauses } = setup();
    for (const t of ['m', 'me', 'met']) {
      s.input(t);
      vi.advanceTimersByTime(100);
    }
    expect(calls).toHaveLength(0);
    vi.advanceTimersByTime(200);
    expect(calls.map((c) => c.text)).toEqual(['met']);
    expect(pauses).toEqual(['met']);
  });

  it('aborts a lookup that typing has overtaken and drops its answer', async () => {
    const { s, calls, last } = setup();
    s.input('a');
    vi.advanceTimersByTime(200);
    s.input('ab');
    expect(calls[0].signal.aborted).toBe(true);
    vi.advanceTimersByTime(200);
    calls[0].ok(['old']);
    await Promise.resolve();
    expect(last()).toEqual({ kind: 'loading', previous: null });
    calls[1].ok(['new']);
    await Promise.resolve();
    expect(last()).toEqual({ kind: 'results', data: ['new'] });
  });

  it('keeps the old results visible while the next ones load', async () => {
    const { s, calls, last } = setup();
    s.input('a');
    vi.advanceTimersByTime(200);
    calls[0].ok(['one']);
    await Promise.resolve();
    s.input('ab');
    expect(last()).toEqual({ kind: 'results', data: ['one'] }); // still shown during the pause
    vi.advanceTimersByTime(200);
    expect(last()).toEqual({ kind: 'loading', previous: ['one'] });
  });

  it('empty input goes idle at once and cancels the lookup', () => {
    const { s, calls, last } = setup();
    s.input('a');
    vi.advanceTimersByTime(200);
    s.input('  ');
    expect(calls[0].signal.aborted).toBe(true);
    expect(last()).toEqual({ kind: 'idle' });
  });

  it('empty answer, error and offline are their own states', async () => {
    const { s, calls, last } = setup();
    s.input('x');
    vi.advanceTimersByTime(200);
    calls[0].ok([]);
    await Promise.resolve();
    expect(last()).toEqual({ kind: 'empty' });
    s.input('xy');
    vi.advanceTimersByTime(200);
    calls[1].fail(new ApiError('offline', 'x'));
    await Promise.resolve();
    expect(last()).toEqual({ kind: 'offline' });
    s.retry();
    calls[2].fail(new Error('boom'));
    await Promise.resolve();
    expect(last()).toEqual({ kind: 'error', message: t('Das hat nicht geklappt. Versuch es noch mal.') });
  });

  it('does not ask again for the same word (trailing space, typing back)', async () => {
    const { s, calls } = setup();
    s.input('abc');
    vi.advanceTimersByTime(200);
    calls[0].ok(['r']);
    await Promise.resolve();
    s.input('abc ');
    s.input('abcd');
    s.input('abc');
    vi.advanceTimersByTime(500);
    expect(calls).toHaveLength(1);
  });

  it('typing back to a word whose lookup was aborted asks again', () => {
    const { s, calls } = setup();
    s.input('abc');
    vi.advanceTimersByTime(200);
    s.input('abcd');
    s.input('abc');
    vi.advanceTimersByTime(200);
    expect(calls.map((c) => c.text)).toEqual(['abc', 'abc']);
  });

  it('dispose cancels timer and lookup', () => {
    const { s, calls } = setup();
    s.input('a');
    s.dispose();
    vi.advanceTimersByTime(500);
    expect(calls).toHaveLength(0);
  });
});
