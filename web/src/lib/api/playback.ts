// Playback: plan, progress, stop, and what this browser can play.
import { call, callToTheEnd, engineUrl } from './core';
import type { PlanRequest, PlanResponse } from './types';

/** The last measured speed is reused for two minutes, so the next play does not wait for a new test. */
const SPEED_TTL_MS = 120_000;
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
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  try {
    const t0 = performance.now();
    const res = await fetch(engineUrl('/swiftly/v1/playback/bandwidth?size=400000'), { credentials: 'include', cache: 'no-store', signal: ctl.signal });
    if (!res.ok) return undefined;
    const bytes = (await res.arrayBuffer()).byteLength;
    const secs = (performance.now() - t0) / 1000;
    const kbps = secs > 0 && bytes > 0 ? Math.round((bytes * 8) / 1000 / secs) : undefined;
    if (kbps) {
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
