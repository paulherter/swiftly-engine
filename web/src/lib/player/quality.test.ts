import { describe, expect, it } from 'vitest';
import { askedLimit, converts, fileKbps, levelFor, onlyRate, readQuality, running, stepName, stepsBelow, writeQuality } from './quality';

const plan = (method: 'direct_play' | 'direct_stream' | 'transcode', reasons: string[] = [], kbps?: number) => ({ method, reasons, url: `/swiftly/v1/play/s/transcode/main.m3u8?sig=a${kbps ? `&maxKbps=${kbps}` : ''}` });

describe('the chosen quality', () => {
  it('is kept, and anything unknown is no choice', () => {
    const kept = new Map<string, string>();
    const store = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) };
    expect(readQuality(store)).toBeUndefined();
    for (const v of [8000, 0]) expect((writeQuality(v, store), readQuality(store))).toBe(v);
    writeQuality(1234, store);
    expect(readQuality(store)).toBeUndefined();
    writeQuality(4000, store);
    writeQuality(undefined, store);
    expect(readQuality(store)).toBeUndefined();
    expect(kept.size).toBe(0);
  });
  it('asks for the line without a choice, for nothing with the original', () => {
    expect([askedLimit(undefined, 9000), askedLimit(0, 9000), askedLimit(4000, 9000)]).toEqual([9000, undefined, 4000]);
  });
  it('offers only what is below the file', () => {
    expect(fileKbps({ size: 9_000_000_000, durationMs: 7_200_000 })).toBe(10_000);
    expect([stepsBelow(60_000), stepsBelow(8000), stepsBelow(undefined)]).toEqual([[40_000, 20_000, 8000, 4000], [4000], []]);
    expect(stepName(40_000)).toBe('40 Mbps');
  });
  it('says what runs, not what was asked for', () => {
    expect(running(plan('transcode', ['bitrate_too_high'], 8000))).toBe(8000);
    expect(running(plan('transcode', ['bitrate_unknown'], 8000))).toBe(8000);
    expect([['bitrate_too_high'], ['bitrate_unknown'], ['bitrate_too_high', 'hdr_unsupported']].map((r) => onlyRate(plan('transcode', r, 8000)))).toEqual([true, true, false]);
    expect(converts(plan('direct_play', ['bitrate_unknown', 'no_transcoder']))).toBe(false);
    expect(running(plan('direct_play', ['bitrate_too_high', 'transcoding_off']))).toBe(0);
    expect(running(plan('transcode', ['video_codec_unsupported'], 8000))).toBe(0);
  });
  it('knows from a plan whether the server converts', () => {
    expect(converts(plan('transcode'))).toBe(true);
    for (const why of ['transcoding_off', 'transcoding_not_allowed']) expect(converts(plan('direct_play', ['bitrate_too_high', why]))).toBe(false);
    expect(converts(plan('direct_play'))).toBeUndefined();
  });
  it('takes the best prepared version within the limit', () => {
    const l = [{ height: 720, bitrateKbps: 2128, original: false }, { height: 1080, bitrateKbps: 8128, original: false }, { height: 1036, bitrateKbps: 12_000, original: true }];
    expect([20_000, 8000, 4000, 1000].map((k) => levelFor(l, k))).toEqual([2, 1, 0, 0]);
    expect(levelFor([], 4000)).toBe(-1);
  });
});
