import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/core';
import type { RequestRow } from '../api/types';
import type { Said } from './events';

const oneRequest = vi.hoisted(() => vi.fn<(id: string) => Promise<RequestRow>>());
vi.mock('../api/client', () => ({ v1: { oneRequest } }));
import { follow, followRequest, isTold, needsOf, newer, nextLook, place } from './request-live';

const row = (more: Partial<RequestRow> = {}): RequestRow => ({ id: 'aa0b', kind: 'movie', state: 'processing', title: 'Nosferatu', tmdbId: 653, createdAt: 1, updatedAt: 1, seasons: [], ...more });

/** The shared connection, played by the test. */
function wire(up: boolean) {
  const ears: ((m: Said) => void)[] = [];
  const links: ((up: boolean) => void)[] = [];
  const w = {
    up,
    held: 0,
    hold: () => (w.held++, () => void w.held--),
    on: (type: string, f: (m: Said) => void) => {
      const ear = (m: Said) => void (m.type === type && f(m));
      ears.push(ear);
      return () => void ears.splice(ears.indexOf(ear), 1);
    },
    onLink: (f: (up: boolean) => void) => (links.push(f), () => void links.splice(links.indexOf(f), 1)),
    say: (r: RequestRow) => [...ears].forEach((f) => f({ type: 'request', request: r })),
    drop: (id: string) => [...ears].forEach((f) => f({ type: 'request_removed', id })),
    turn: (on: boolean) => ((w.up = on), [...links].forEach((f) => f(on))),
    ears
  };
  return w;
}
let seen: () => void;
const page = { visibilityState: 'visible', addEventListener: (_: string, f: () => void) => (seen = f), removeEventListener: () => {} };
beforeEach(() => {
  vi.useFakeTimers();
  page.visibilityState = 'visible';
  vi.stubGlobal('document', page);
  oneRequest.mockReset();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('when to look', () => {
  it('without a socket soon at first, then every ten seconds', () => {
    expect([0, 1, 2, 3, 4, 50].map((n) => nextLook(n, false, 'news'))).toEqual([1000, 2000, 4000, 8000, 10_000, 10_000]);
  });
  it('with a socket only now and then, unless something nobody tells of is due', () => {
    expect(nextLook(0, true, 'news')).toBe(60_000);
    expect(nextLook(0, true, 'soon')).toBe(1000);
    expect(nextLook(30, true, 'soon')).toBe(60_000);
  });
  it('never when nothing is expected', () => expect(nextLook(0, false, 'off')).toBeNull());
  it('a fulfilled request is done once its title has a page', () => {
    expect(needsOf(row({ state: 'available' }))).toBe('soon');
    expect(needsOf(row({ state: 'available', itemId: 'x' }))).toBe('off');
    expect(['pending', 'approved', 'processing', 'declined', 'failed'].map((state) => needsOf({ state: state as RequestRow['state'] }))).toEqual(['news', 'news', 'news', 'off', 'off']);
  });
  it('a Seerr behind the engine tells nothing on the socket', () => expect([isTold('17'), isTold('0c5f1c2e9a7b4d10')]).toEqual([false, true]));
});

describe('follow', () => {
  const start = (link: ReturnType<typeof wire>, more = {}) => {
    const look = vi.fn(async () => {});
    const told = vi.fn();
    const f = follow({ look, needs: () => 'news', told, ...more }, link);
    return { look, told, f };
  };
  it('shows what the socket says and does not ask meanwhile', async () => {
    const w = wire(true);
    const { look, told } = start(w);
    w.say(row({ progress: 9 }));
    w.say(row({ progress: 32 }));
    await vi.advanceTimersByTimeAsync(50_000);
    expect(told.mock.calls.map(([r]) => (r as RequestRow).progress)).toEqual([9, 32]);
    expect(look).not.toHaveBeenCalled();
  });
  it('asks by itself without a socket, and once more when the socket is back', async () => {
    const w = wire(false);
    const { look } = start(w);
    await vi.advanceTimersByTimeAsync(7000);
    expect(look).toHaveBeenCalledTimes(3);
    w.turn(true);
    expect(look).toHaveBeenCalledTimes(4);
    await vi.advanceTimersByTimeAsync(50_000);
    expect(look).toHaveBeenCalledTimes(4);
    w.turn(false);
    await vi.advanceTimersByTimeAsync(1000);
    expect(look).toHaveBeenCalledTimes(5);
  });
  it('asks although the socket is up when it does not speak of these requests', async () => {
    const { look } = start(wire(true), { tells: () => false });
    await vi.advanceTimersByTimeAsync(3000);
    expect(look).toHaveBeenCalledTimes(2);
  });
  it('rests while the page is hidden, looks at once when it is back, and ends when it is left', async () => {
    const w = wire(false);
    const { look, f } = start(w);
    page.visibilityState = 'hidden';
    seen();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(look).not.toHaveBeenCalled();
    page.visibilityState = 'visible';
    seen();
    expect(look).toHaveBeenCalledTimes(1);
    f.stop();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(look).toHaveBeenCalledTimes(1);
    expect([w.held, w.ears.length]).toEqual([0, 0]);
  });
  it('a failed answer does not end it', async () => {
    const look = vi.fn(() => Promise.reject(new Error('offline')));
    follow({ look, needs: () => 'news', told: () => {} }, wire(false));
    await vi.advanceTimersByTimeAsync(7000);
    expect(look).toHaveBeenCalledTimes(3);
  });
});

describe('the request of a page', () => {
  function open(w: ReturnType<typeof wire>, find: (r: RequestRow) => string = (r) => r.itemId ?? '') {
    let now = row({ state: 'approved' });
    let item = '';
    const shown: string[] = [];
    const gone = vi.fn();
    const f = followRequest(
      {
        id: now.id,
        now: () => now,
        itemId: () => item,
        find: async (r) => find(r),
        show: (r, i) => {
          now = r;
          item = i;
          shown.push([r.state, r.progress, i].filter((x) => x != null && x !== '').join(' '));
        },
        gone
      },
      w
    );
    return { shown, gone, f };
  }
  it('goes from searching over the percent to its page', async () => {
    const w = wire(true);
    const { shown } = open(w);
    for (const [n, progress] of [9, 32, 71].entries()) w.say(row({ progress, updatedAt: n + 2 }));
    w.say(row({ state: 'available', itemId: 'film1', updatedAt: 9 }));
    await vi.advanceTimersByTimeAsync(0);
    expect(shown).toEqual(['processing 9', 'processing 32', 'processing 71', 'available film1']);
  });
  it('fulfilled before the library has the title: keeps its word and looks until it is there', async () => {
    const w = wire(true);
    const { shown } = open(w);
    w.say(row({ progress: 100, updatedAt: 2 }));
    w.say(row({ state: 'available', updatedAt: 3 }));
    oneRequest.mockResolvedValueOnce(row({ state: 'available', updatedAt: 3 })).mockResolvedValue(row({ state: 'available', updatedAt: 3, itemId: 'film1' }));
    await vi.advanceTimersByTimeAsync(900);
    expect(shown).toEqual(['processing 100']);
    await vi.advanceTimersByTimeAsync(2500);
    expect(shown).toEqual(['processing 100', 'available film1']);
    await vi.advanceTimersByTimeAsync(120_000);
    expect(oneRequest).toHaveBeenCalledTimes(2);
  });
  it('says so after a while when the title does not come', async () => {
    const w = wire(true);
    const { shown } = open(w);
    oneRequest.mockResolvedValue(row({ state: 'available', updatedAt: 3 }));
    w.say(row({ state: 'available', updatedAt: 3 }));
    await vi.advanceTimersByTimeAsync(40_000);
    expect(shown[0]).toBe('available');
  });
  it('an answer that was overtaken does not turn the percent back', async () => {
    const w = wire(true);
    const { shown } = open(w);
    w.say(row({ progress: 71, updatedAt: 5 }));
    w.say(row({ progress: 32, updatedAt: 4 }));
    await vi.advanceTimersByTimeAsync(0);
    expect(shown.at(-1)).toBe('processing 71');
  });
  it('takes no notice of other requests', async () => {
    const w = wire(true);
    const { shown } = open(w);
    w.say(row({ id: 'other', progress: 5 }));
    await vi.advanceTimersByTimeAsync(0);
    expect(shown).toEqual([]);
  });
  it('deleted in another window: the socket says so, once and for this one only', async () => {
    const w = wire(true);
    const { gone } = open(w);
    w.drop('other');
    expect(gone).not.toHaveBeenCalled();
    w.drop('aa0b');
    w.drop('aa0b');
    expect(gone).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(120_000);
    expect(oneRequest).not.toHaveBeenCalled();
  });
  it('without a socket the next look finds it deleted; no answer at all says nothing', async () => {
    const { gone } = open(wire(false));
    oneRequest.mockRejectedValueOnce(new ApiError('offline', 'x')).mockRejectedValue(new ApiError('server', 'x', 'not_found', 0, 404));
    await vi.advanceTimersByTimeAsync(1000);
    expect(gone).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(gone).toHaveBeenCalledTimes(1);
    expect(oneRequest).toHaveBeenCalledTimes(2);
  });
});

describe('the list', () => {
  const list = { waiting: [row({ id: 'w', state: 'pending', createdAt: 3 })], latest: [row({ id: 'l', createdAt: 2 }), row({ id: 'k', createdAt: 1 })] };
  const ids = (d: typeof list) => [d.waiting.map((r) => r.id).join(), d.latest.map((r) => r.id).join()];
  it('a row changes where it stands', () => {
    const d = place(list, row({ id: 'l', progress: 40, createdAt: 2, updatedAt: 2 }), { id: 'me', manage: false });
    expect(ids(d)).toEqual(['w', 'l,k']);
    expect(d.latest[0].progress).toBe(40);
  });
  it('an approved one leaves what waits', () => expect(ids(place(list, row({ id: 'w', state: 'approved', createdAt: 3, updatedAt: 2 }), { id: 'me', manage: true }))).toEqual(['', 'w,l,k']));
  it('a new one of somebody else shows to managers only', () => {
    const n = row({ id: 'n', state: 'pending', userId: 'anna', createdAt: 9 });
    expect(ids(place(list, n, { id: 'me', manage: true }))).toEqual(['w,n', 'l,k']);
    expect(ids(place(list, n, { id: 'me', manage: false }))).toEqual(['w', 'l,k']);
    expect(ids(place(list, n, { id: 'anna', manage: false }))).toEqual(['w', 'n,l,k']);
  });
  it('the newer answer counts', () => expect(newer(row({ updatedAt: 5, progress: 7 }), row({ updatedAt: 4 })).progress).toBe(7));
});
