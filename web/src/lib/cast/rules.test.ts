import { describe, expect, it } from 'vitest';
import { buildCastMedia, castAudioPlayable, castButtonShown, castCapable, castPlayable, castReduce, reachableByDevice, reportDue, resumeAt, type CastState } from './rules';
import type { PlanStream } from '../api/types';

const stream = (kind: PlanStream['kind'], codec: string, index = 0): PlanStream => ({ index, kind, codec, isDefault: true });
const plan = (o: Partial<Parameters<typeof castPlayable>[0]> = {}) => ({
  url: '/swiftly/v1/play/s1/file?sig=abc',
  container: 'mov,mp4,m4a,3gp,3g2,mj2',
  streams: [stream('video', 'h264'), stream('audio', 'aac', 1)],
  audioIndex: 1,
  needsHls: false,
  ...o
});

describe('who gets a button', () => {
  const chrome = 'Mozilla/5.0 (Macintosh) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';
  it('Chromium on a secure page only', () => {
    expect(castCapable({ userAgent: chrome, secure: true })).toBe(true);
    expect(castCapable({ userAgent: chrome + ' Edg/130', secure: true })).toBe(true);
    expect(castCapable({ userAgent: chrome, secure: false })).toBe(false);
    expect(castCapable({ userAgent: 'Mozilla/5.0 (Macintosh) AppleWebKit/605 Version/18 Safari/605', secure: true })).toBe(false);
    expect(castCapable({ userAgent: 'Mozilla/5.0 (iPhone) AppleWebKit/605 CriOS/130 Safari/604', secure: true })).toBe(false);
    expect(castCapable({ userAgent: 'Mozilla/5.0 Gecko/20100101 Firefox/130.0', secure: true })).toBe(false);
  });
  it('no state but unavailable shows a button', () => {
    expect(castButtonShown({ kind: 'unavailable' })).toBe(false);
    expect(castButtonShown({ kind: 'ready' })).toBe(true);
    expect(castButtonShown({ kind: 'error', reason: 'failed' })).toBe(true);
  });
});

describe('what the receiver plays', () => {
  it('h264 + aac in mp4 plays as a file', () => {
    expect(castPlayable(plan())).toEqual({ ok: true, contentType: 'video/mp4', hls: false });
  });
  it('the server HLS plays whatever its source was', () => {
    expect(castPlayable(plan({ url: '/swiftly/v1/play/s1/transcode/main.m3u8?sig=abc', container: 'matroska' }))).toEqual({ ok: true, contentType: 'application/x-mpegURL', hls: true });
  });
  it('hevc, mkv, ac3 or a chosen track are refused', () => {
    expect(castPlayable(plan({ streams: [stream('video', 'hevc'), stream('audio', 'aac', 1)] })).ok).toBe(false);
    expect(castPlayable(plan({ container: 'matroska,webm' })).ok).toBe(false);
    expect(castPlayable(plan({ streams: [stream('video', 'h264'), stream('audio', 'ac3', 1)] })).ok).toBe(false);
    expect(castPlayable(plan({ needsHls: true })).ok).toBe(false);
  });
  it('judges the audio track the plan plays', () => {
    const streams = [stream('video', 'h264'), stream('audio', 'ac3', 1), stream('audio', 'aac', 2)];
    expect(castPlayable(plan({ streams, audioIndex: 2 })).ok).toBe(true);
    expect(castPlayable(plan({ streams, audioIndex: 1 })).ok).toBe(false);
  });
  it('songs by codec', () => {
    expect(castAudioPlayable({ canPlayInBrowser: true, url: '/x', mime: 'audio/flac', codec: 'flac' })).toBe(true);
    expect(castAudioPlayable({ canPlayInBrowser: true, url: '/x', mime: 'audio/x-wav', codec: 'pcm_s16le' })).toBe(false);
    expect(castAudioPlayable({ canPlayInBrowser: false, url: '/x', mime: 'audio/mpeg' })).toBe(false);
  });
});

describe('the load request', () => {
  const toAbsolute = (p: string) => new URL(p.replace(/^\//, ''), 'https://nas.example:8090/').href;
  const base = { playable: { ok: true as const, contentType: 'video/mp4', hls: false }, url: '/swiftly/v1/play/s1/file?sig=a%2Bb', title: 'Film', startMs: 12_345.6, durationMs: 90_000, toAbsolute };
  it('uses the signed address on the address the browser reached the server at', () => {
    expect(buildCastMedia(base)).toMatchObject({ url: 'https://nas.example:8090/swiftly/v1/play/s1/file?sig=a%2Bb', contentType: 'video/mp4', startMs: 12346, title: 'Film', tracks: [], activeTrackIds: [] });
  });
  it('adds the shown subtitle as a VTT track and activates it', () => {
    const m = buildCastMedia({ ...base, subtitle_track: { index: 3, path: '/swiftly/v1/play/s1/subs/3.vtt?sig=x', language: 'de', name: 'Deutsch' } });
    expect(m).toMatchObject({ tracks: [{ id: 4, url: 'https://nas.example:8090/swiftly/v1/play/s1/subs/3.vtt?sig=x', language: 'de' }], activeTrackIds: [4] });
  });
  it('a loopback address cannot be reached by the device', () => {
    expect(buildCastMedia({ ...base, toAbsolute: (p) => new URL(p.replace(/^\//, ''), 'http://localhost:8090/').href })).toEqual({ problem: 'unreachable' });
    expect(reachableByDevice('http://192.168.1.5:8090/x')).toBe(true);
    expect(reachableByDevice('http://127.0.0.1/x')).toBe(false);
    expect(reachableByDevice('http://[::1]/x')).toBe(false);
  });
});

describe('the session state', () => {
  const connected = { type: 'connected', device: 'Wohnzimmer', positionMs: 5000, durationMs: 60_000, volume: 0.5, muted: false } as const;
  it('goes unavailable -> ready -> connecting -> casting -> ready', () => {
    let s: CastState = { kind: 'unavailable' };
    s = castReduce(s, { type: 'request' });
    expect(s.kind).toBe('unavailable');
    s = castReduce(s, { type: 'sdk', ok: true });
    s = castReduce(s, { type: 'request' });
    expect(s.kind).toBe('connecting');
    s = castReduce(s, connected);
    expect(s).toMatchObject({ kind: 'casting', device: 'Wohnzimmer', positionMs: 5000 });
    s = castReduce(s, { type: 'remote', positionMs: 7000, paused: true });
    expect(s).toMatchObject({ positionMs: 7000, paused: true, volume: 0.5 });
    s = castReduce(s, { type: 'ended' });
    expect(s.kind).toBe('ready');
  });
  it('a problem is shown and dismissed; the button stays', () => {
    let s: CastState = castReduce({ kind: 'connecting' }, { type: 'problem', reason: 'failed' });
    expect(s).toEqual({ kind: 'error', reason: 'failed' });
    expect(castReduce(s, { type: 'request' }).kind).toBe('connecting');
    s = castReduce(s, { type: 'dismiss' });
    expect(s.kind).toBe('ready');
  });
  it('a failed SDK stays without a button; remote patches outside casting do nothing', () => {
    expect(castReduce({ kind: 'unavailable' }, { type: 'sdk', ok: false })).toEqual({ kind: 'unavailable' });
    expect(castReduce({ kind: 'ready' }, { type: 'remote', positionMs: 1 })).toEqual({ kind: 'ready' });
  });
});

describe('progress and return', () => {
  it('reports every 10 s and on a play/pause flip', () => {
    expect(reportDue(0, 9_999, false)).toBe(false);
    expect(reportDue(0, 10_000, false)).toBe(true);
    expect(reportDue(5_000, 5_100, true)).toBe(true);
  });
  it('returns inside the file', () => {
    expect(resumeAt(30_000, 60_000)).toBe(30_000);
    expect(resumeAt(60_000, 60_000)).toBe(59_000);
    expect(resumeAt(-5, 0)).toBe(0);
  });
});
