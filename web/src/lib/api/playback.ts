// Playback: plan, progress, stop, and what this browser can play.
import { call, callToTheEnd, engineUrl } from './core';
import type { PlanRequest, PlanResponse } from './types';

/** The last measured speed is good for an hour, so the next film does not wait for a new test. It goes earlier when the line may be another one. */
const SPEED_TTL_MS = 3_600_000;
/** Counts what makes a speed old: a test that ran across such a moment is used once and not kept. */
let lineNo = 0;
/** The next film measures the line anew: the network changed, or a film ran out of data. */
export function forgetLineSpeed(): void {
  lineNo++;
  try {
    sessionStorage.removeItem('swiftly.lineKbps');
  } catch {
    /* private mode: nothing is kept there */
  }
}
let network = 0;
/** Goes up with every change of the network: what was measured under another number is about another line. */
export const networkNo = (): number => network;
const moved = () => (network++, forgetLineSpeed());
type Network = EventTarget & { type?: string; effectiveType?: string };
if (typeof window !== 'undefined' && 'addEventListener' in window) {
  window.addEventListener('online', moved);
  window.addEventListener('offline', moved);
  // Safari and Firefox do not have it. It also fires when the browser only corrects its own guess a little.
  const net = (navigator as Navigator & { connection?: Network }).connection;
  const kind = () => `${net?.type}/${net?.effectiveType}`;
  let was = kind();
  net?.addEventListener?.('change', () => {
    if (kind() === was) return;
    was = kind();
    moved();
  });
}
function cachedSpeed(): number | undefined {
  try {
    const [t, k] = (sessionStorage.getItem('swiftly.lineKbps') ?? '').split(':').map(Number);
    return t && k && Date.now() - t < SPEED_TTL_MS ? k : undefined;
  } catch {
    return undefined;
  }
}

/**
 * A bounded download test (400 KB: 0.6 s on a 5 Mbit line, 1 MB took 1.6 s) against the engine: the line speed in kbit/s, or undefined when it
 * failed or took too long. The engine keeps the same number for its night job.
 */
export async function measureBandwidth(timeoutMs = 4000): Promise<number | undefined> {
  const cached = cachedSpeed();
  if (cached) return cached;
  const mine = lineNo;
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  try {
    const t0 = performance.now();
    const res = await fetch(engineUrl('/swiftly/v1/playback/bandwidth?size=400000'), { credentials: 'include', cache: 'no-store', signal: ctl.signal });
    if (!res.ok) return undefined;
    const bytes = (await res.arrayBuffer()).byteLength;
    const secs = (performance.now() - t0) / 1000;
    const kbps = secs > 0 && bytes > 0 ? Math.round((bytes * 8) / 1000 / secs) : undefined;
    if (kbps && mine === lineNo) {
      try {
        sessionStorage.setItem('swiftly.lineKbps', `${Date.now()}:${kbps}`);
      } catch {
        /* private mode: just measure again next time */
      }
    }
    return kbps;
  } catch {
    return undefined;
  } finally {
    clearTimeout(timer);
  }
}

export const playbackApi = {
  plan: (r: PlanRequest) => call<PlanResponse>('POST', '/playback/plan', r),
  progress: (session: string, positionMs: number, paused: boolean, audioIndex?: number, subtitleIndex?: number) =>
    call<void>('POST', `/playback/${session}/progress`, { positionMs, paused, audioIndex, subtitleIndex }),
  stop: (session: string, positionMs: number) => callToTheEnd<void>('POST', `/playback/${session}/stop`, { positionMs }),
  /** Ends the HLS encode of a play session so a new one may start (own sessions only). */
  stopEncoding: (playSessionId: string) =>
    callToTheEnd<void>('DELETE', `/playback/${playSessionId}/encoding`).then(() => undefined, () => undefined)
};

export { probeCaps as browserCapabilities } from '../player/caps';
