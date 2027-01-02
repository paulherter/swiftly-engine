import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const MIN = 60_000;
let asked = 0;
/** The switch for the list of levels. */
let lists = false;
/** What the server remembers of this network. */
let remembered: { kbps?: number; here?: boolean } = {};
let network: EventTarget & { type?: string; effectiveType?: string };
let page: EventTarget;

/** The module anew, as after loading the page; what it keeps stays in the tab. */
const load = async () => (vi.resetModules(), await import('./playback'));

beforeEach(() => {
  vi.useFakeTimers({ now: new Date('2026-12-30T20:00:00Z') });
  asked = 0;
  remembered = {};
  lists = false;
  const kept = new Map<string, string>();
  page = new EventTarget();
  network = Object.assign(new EventTarget(), { effectiveType: '4g' });
  vi.stubGlobal('sessionStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
  vi.stubGlobal('localStorage', { getItem: () => (lists ? '1' : null) });
  vi.stubGlobal('window', page);
  vi.stubGlobal('document', { cookie: '', documentElement: {} });
  vi.stubGlobal('navigator', { connection: network, userAgent: 'test', platform: 'test', vendor: '', language: 'de' });
  vi.stubGlobal('location', { href: 'http://x/web/' });
  vi.stubGlobal('fetch', async (url: string) => {
    if (String(url).endsWith('/bandwidth/last')) return Response.json(remembered);
    asked++;
    vi.advanceTimersByTime(100);
    return new Response(new Uint8Array(400_000));
  });
});
afterEach(() => (vi.useRealTimers(), vi.unstubAllGlobals()));

describe('the speed of the line', () => {
  it('is good for an hour', async () => {
    const { measureBandwidth } = await load();
    const first = await measureBandwidth();
    expect(first).toBe(32_000);
    vi.advanceTimersByTime(30 * MIN);
    expect(await measureBandwidth()).toBe(first);
    expect(asked).toBe(1);
    vi.advanceTimersByTime(31 * MIN);
    await measureBandwidth();
    expect(asked).toBe(2);
  });

  it('is measured anew in another network, and after having been offline', async () => {
    const { measureBandwidth } = await load();
    await measureBandwidth();
    // The browser tells of every small change of its own guess: that is the same network.
    network.dispatchEvent(new Event('change'));
    await measureBandwidth();
    expect(asked).toBe(1);
    network.effectiveType = '3g';
    network.dispatchEvent(new Event('change'));
    await measureBandwidth();
    expect(asked).toBe(2);
    for (const e of ['offline', 'online']) {
      page.dispatchEvent(new Event(e));
      await measureBandwidth();
    }
    expect(asked).toBe(4);
  });

  it('is measured anew after a film has stalled', async () => {
    const { forgetLineSpeed, measureBandwidth } = await load();
    await measureBandwidth();
    forgetLineSpeed();
    await measureBandwidth();
    expect(asked).toBe(2);
  });

  it('does not keep what was measured across a change of the network', async () => {
    const { measureBandwidth } = await load();
    const m = measureBandwidth();
    page.dispatchEvent(new Event('online'));
    expect(await m).toBeGreaterThan(0);
    await measureBandwidth();
    expect(asked).toBe(2);
  });

  it('is what the last film here ran on, without a test, until a film stalls', async () => {
    remembered = { kbps: 9000, here: true };
    lists = true;
    const { measureBandwidth, forgetLineSpeed, noteLineSpeed } = await load();
    expect(await measureBandwidth()).toBe(9000);
    expect(asked).toBe(0);
    forgetLineSpeed();
    expect(await measureBandwidth()).toBe(32_000);
    noteLineSpeed(7000);
    expect(await measureBandwidth()).toBe(7000);
    expect(asked).toBe(1);
    // A film that will not change its quality needs to know it now.
    expect(await measureBandwidth(true)).toBe(32_000);
    expect(asked).toBe(2);
  });
  it('from another network is no answer', async () => {
    remembered = { kbps: 9000 };
    lists = true;
    const { measureBandwidth } = await load();
    expect(await measureBandwidth()).toBe(32_000);
  });
});
