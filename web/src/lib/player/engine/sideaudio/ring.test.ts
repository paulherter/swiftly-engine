import { describe, expect, it } from 'vitest';
import { createRing, RingReader, RingWriter, setRatio } from './ring';
import { DriftController, NUDGE_MS, RESYNC_MS } from './drift';

const ramp = (n: number, from = 0) => Float32Array.from({ length: n }, (_, i) => from + i);

describe('ring', () => {
  it('hands frames from the writer to the reader in order, wrapping around', () => {
    const init = createRing(2, 8, 48000);
    const w = new RingWriter(init);
    const r = new RingReader(init);
    const out = [new Float32Array(5), new Float32Array(5)];
    for (let round = 0; round < 4; round++) {
      expect(w.write([ramp(5, round * 5), ramp(5, round * 5)], 5)).toBe(5);
      // the reader needs one frame of look-ahead for the interpolation
      expect(r.read(out, 4)).toBe(4);
      expect(Array.from(out[0].slice(0, 4))).toEqual([0, 1, 2, 3].map((x) => x + round * 5 - (round > 0 ? 0 : 0)).slice(0, 4).map((_, i) => (round === 0 ? i : round * 5 - 1 + i)));
      r.read(out, 1);
    }
  });
  it('is full when the reader falls behind, and gives silence when it runs dry', () => {
    const init = createRing(1, 4, 48000);
    const w = new RingWriter(init);
    const r = new RingReader(init);
    expect(w.write([ramp(10)], 10)).toBe(4);
    expect(w.free).toBe(0);
    const out = [new Float32Array(6).fill(9)];
    r.read(out, 6);
    expect(Array.from(out[0].slice(3))).toEqual([0, 0, 0]);
  });
  it('a flush drops the queued frames and moves the base position', () => {
    const init = createRing(1, 16, 1000);
    const w = new RingWriter(init);
    const r = new RingReader(init);
    w.write([ramp(10)], 10);
    w.flush(5000);
    const out = [new Float32Array(2)];
    r.read(out, 2);
    expect(r.available).toBe(0);
    expect(r.positionMs()).toBe(5000);
    w.write([ramp(10, 100)], 10);
    r.read(out, 2);
    expect(Array.from(out[0])).toEqual([100, 101]);
    expect(r.positionMs()).toBeCloseTo(5002, 5);
  });
  it('a ratio above 1 plays faster', () => {
    const init = createRing(1, 4000, 1000);
    const w = new RingWriter(init);
    const r = new RingReader(init);
    w.write([ramp(2000)], 2000);
    setRatio(init, 1.01);
    r.read([new Float32Array(1000)], 1000);
    expect(r.positionMs()).toBeCloseTo(1010, -1);
  });
});

describe('drift controller', () => {
  it('leaves a small drift alone', () => {
    expect(new DriftController().step(1000 + NUDGE_MS - 1, 1000)).toEqual({ kind: 'ok' });
  });
  it('nudges above 40 ms: audio ahead plays slower, audio late plays faster', () => {
    const c = new DriftController();
    const ahead = c.step(1100, 1000);
    const late = new DriftController().step(900, 1000);
    expect(ahead.kind === 'nudge' && ahead.ratio < 1).toBe(true);
    expect(late.kind === 'nudge' && late.ratio > 1).toBe(true);
  });
  it('keeps nudging until it is settled, not just under the threshold', () => {
    const c = new DriftController();
    c.step(1060, 1000);
    expect(c.step(1030, 1000).kind).toBe('nudge');
    expect(c.step(1010, 1000)).toEqual({ kind: 'ok' });
  });
  it('resyncs above 200 ms', () => {
    expect(new DriftController().step(1000 + RESYNC_MS + 1, 1000)).toEqual({ kind: 'resync' });
    expect(new DriftController().step(1000 - RESYNC_MS - 1, 1000)).toEqual({ kind: 'resync' });
  });
});
