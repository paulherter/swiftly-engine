import { describe, expect, it } from 'vitest';
import Hls from 'hls.js';
import { FEED_SECONDS, feedEstimate, feedSample, restSeconds, slowFragTarget } from './abr-guard';

// The G9 ladder in hls.js' order: 720p prepared, 1080p prepared, 1080p original.
const ladder = [2328, 8928, 5135];

describe('abr guard', () => {
  it('steps the original level down to 720p when the line fell to 3 Mbit', () => {
    // 1.5 MB in 4 s = 3 Mbit/s
    expect(slowFragTarget({ levelKbps: ladder, level: 2, loadedBytes: 1_500_000, streamingMs: 4000 })).toBe(0);
  });
  it('picks the highest level the measured speed can carry', () => {
    // 3.2 Mbit/s: 80 % = 2.56 Mbit, so 2.3 Mbit is the best below 5.1 Mbit
    expect(slowFragTarget({ levelKbps: [1000, 2328, 5135], level: 2, loadedBytes: 1_600_000, streamingMs: 4000 })).toBe(1);
  });
  it('leaves a segment alone that loads fast enough', () => {
    expect(slowFragTarget({ levelKbps: ladder, level: 2, loadedBytes: 5_000_000, streamingMs: 2000 })).toBeNull();
    expect(slowFragTarget({ levelKbps: ladder, level: 2, loadedBytes: 3_000_000, streamingMs: 5000 })).toBeNull(); // 4.8 Mbit, share 0.93
  });
  it('does not judge on a first chunk or the lowest level', () => {
    expect(slowFragTarget({ levelKbps: ladder, level: 2, loadedBytes: 50_000, streamingMs: 3000 })).toBeNull();
    expect(slowFragTarget({ levelKbps: ladder, level: 2, loadedBytes: 400_000, streamingMs: 800 })).toBeNull();
    expect(slowFragTarget({ levelKbps: ladder, level: 0, loadedBytes: 100_000, streamingMs: 5000 })).toBeNull();
  });
  it('falls back to the lowest level when none fits', () => {
    expect(slowFragTarget({ levelKbps: ladder, level: 1, loadedBytes: 200_000, streamingMs: 4000 })).toBe(0);
  });
  it('computes the rest of a segment', () => {
    expect(restSeconds(5_000_000, 1_500_000, 4000)).toBeCloseTo(9.33, 1);
    expect(restSeconds(5_000_000, 0, 1000)).toBe(Infinity);
  });
  it('builds one estimator sample at the measured speed', () => {
    const s = feedSample(3000);
    expect((s.bytes * 8) / s.durationMs).toBeCloseTo(3000, 0); // kbit/s
    expect(s.durationMs).toBe(FEED_SECONDS * 1000);
  });
  it('leaves an hls.js without an estimator alone', () => {
    expect(feedEstimate({} as never, 3000)).toBe(false);
    expect(feedEstimate({ abrController: { bwEstimator: { sample: () => {} } } } as never, 0)).toBe(false);
  });
  it('pulls the real hls.js estimate down to the measured line, so it does not step up again', () => {
    const h = new Hls({ abrEwmaFastVoD: 2, abrEwmaSlowVoD: 5, abrEwmaDefaultEstimate: 1_000_000 });
    const est = (h as unknown as { abrController: { bwEstimator: { sample(d: number, b: number): void } } }).abrController.bwEstimator;
    for (let i = 0; i < 6; i++) est.sample(2000, (20_000_000 / 8) * 2); // 20 Mbit/s fast line, six segments
    expect(h.bandwidthEstimate).toBeGreaterThan(15_000_000);
    expect(feedEstimate(h, 3000)).toBe(true);
    // up factor 0.65: a level is only chosen when estimate * 0.65 covers it; 5.1 Mbit needs 7.9 Mbit
    expect(h.bandwidthEstimate * 0.65).toBeLessThan(5_135_000);
    expect(h.bandwidthEstimate).toBeLessThan(4_000_000);
    h.destroy();
  });
});
