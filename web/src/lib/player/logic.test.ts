import { describe, expect, it } from 'vitest';
import type { Item, PlanStream } from '../api/types';
import { audioRoute, clock, endsAt, isHls, isTextSub, nextWay, placeFile, placeRunMs, resumeMs, sigOf, subtitlePath, trackTech, parsePartial, shouldRefetch, subFormat, subtitleFile, fontPath, unsupportedReason } from './logic';

describe('player logic', () => {
  it('formats the clock', () => {
    expect(clock(23 * 60_000 + 41_000)).toBe('23:41');
    expect(clock(3_723_000)).toBe('1:02:03');
    expect(clock(1_219_000, true)).toBe('−20:19');
    expect(clock(-5)).toBe('0:00');
    // Like the app: a begun second is not counted, so 4:22.6 of ten minutes leaves 5:37.
    expect(clock(262_600)).toBe('4:22');
    expect(clock(600_000 - 262_600, true)).toBe('−5:37');
  });
  it('gives up a way that did not play, one after the other', () => {
    const p = (method: string, optimized = false) => ({ method, optimized, url: '' }) as Parameters<typeof nextWay>[0];
    expect(nextWay(p('direct_play'), [], false, false)).toEqual(['direct_play']);
    expect(nextWay(p('direct_stream'), ['direct_play'], false, false)).toEqual(['direct_play', 'direct_stream']);
    // A converted picture is the last way; a film that already played, a channel and a ready copy are no case for another one.
    expect([nextWay(p('transcode'), [], false, false), nextWay(p('direct_play'), [], true, false), nextWay(p('direct_play'), [], false, true), nextWay(p('direct_play', true), [], false, false), nextWay(p('direct_play'), ['direct_play'], false, false)]).toEqual([null, null, null, null, null]);
  });
  it('computes the end time', () => {
    expect(endsAt(60 * 60_000, new Date(2026, 0, 1, 20, 14))).toBe('21:14');
  });
  it('tells text from picture subtitles', () => {
    expect(isTextSub({ index: 1, kind: 'subtitle', codec: 'subrip', isDefault: false })).toBe(true);
    expect(isTextSub({ index: 1, kind: 'subtitle', codec: 'hdmv_pgs_subtitle', isDefault: false })).toBe(false);
    expect(isTextSub({ index: 1, kind: 'audio', codec: 'aac', isDefault: false })).toBe(false);
  });
  it('reads the signature and builds subtitle paths', () => {
    expect(sigOf('/swiftly/v1/play/ps/file?sig=a%2Bb')).toBe('a+b');
    expect(subtitlePath('ps', 3, 'a+b')).toBe('/swiftly/v1/play/ps/subs/3.vtt?sig=a%2Bb');
    expect(isHls('/x/index.m3u8?sig=1')).toBe(true);
    expect(isHls('/x/file?sig=1.m3u8')).toBe(false);
  });
  it('ignores tiny and nearly finished positions for resume', () => {
    const m = (pos: number, played = false) => ({ runtimeMs: 100_000, userData: { played, positionMs: pos } }) as Item;
    expect(resumeMs(m(10_000))).toBe(0);
    expect(resumeMs(m(50_000))).toBe(50_000);
    expect(resumeMs(m(97_000))).toBe(0);
    expect(resumeMs(m(50_000, true))).toBe(0);
  });
  it('a place in a longer cut is measured by that cut', () => {
    const m = (pos: number, file?: string) => ({ runtimeMs: 100_000, files: [{ id: 'a', durationMs: 100_000 }, { id: 'b', durationMs: 170_000 }], userData: { played: false, positionMs: pos, positionFileId: file } }) as unknown as Item;
    expect(resumeMs(m(110_000, 'b'))).toBe(110_000);
    expect(placeFile(m(110_000, 'b'))?.id).toBe('b');
    expect(placeRunMs(m(110_000, 'b'))).toBe(170_000);
    expect(resumeMs(m(110_000))).toBe(0);
    expect(resumeMs(m(165_000, 'b'))).toBe(0);
    expect(placeRunMs(m(50_000, 'gone'))).toBe(100_000);
  });
  it('resumes a watched title that was started again lately', () => {
    const m = (daysAgo: number) =>
      ({ runtimeMs: 100_000, userData: { played: true, positionMs: 50_000, lastPlayedAt: Date.now() - daysAgo * 86_400_000 } }) as Item;
    expect(resumeMs(m(1))).toBe(50_000);
    expect(resumeMs(m(61))).toBe(0);
  });
});

import { awayWaitMs, hlsPath, mayRenew, needsHls, needsHlsFor, planLimit } from './logic';
describe('hls', () => {
  it('asks for a stream only when there is no plain file', () => {
    expect(needsHls('direct_play')).toBe(false);
    expect(needsHls('direct_stream')).toBe(true);
    expect(needsHls('transcode')).toBe(true);
    expect(needsHls('needs_player')).toBe(false);
  });
  it('builds the master playlist address', () => {
    const p = hlsPath('i1', 's1', 'f1', 2);
    expect(p.startsWith('videos/i1/master.m3u8?')).toBe(true);
    expect(p).toContain('MediaSourceId=f1');
    expect(p).toContain('AudioStreamIndex=2');
    expect(hlsPath('i1', 's1', 'f1')).not.toContain('AudioStreamIndex');
    expect(hlsPath('i1', 's1', 'f1')).not.toContain('StartMs');
    expect(hlsPath('i1', 's1', 'f1', 2, 'direct_stream', 61_000.4)).toContain('StartMs=61000');
    expect(p).not.toMatch(/api_key|token/i);
  });
});

describe('subtitle parts', () => {
  it('builds the address with the playhead and reads the part header', () => {
    expect(subtitlePath('ps', 3, 'a', 301_250.4)).toBe('/swiftly/v1/play/ps/subs/3.vtt?sig=a&start=301250');
    expect(subtitlePath('ps', 3, 'a', 0)).not.toContain('start');
    expect(parsePartial('280-320')).toEqual({ from: 280, to: 320 });
    expect(parsePartial(null)).toBeNull();
    expect(parsePartial('junk')).toBeNull();
  });
  it('asks again before the part ends, after a seek, and now and then for the whole track', () => {
    const part = { from: 280, to: 320 };
    expect(shouldRefetch(null, 9999, 999)).toBe(false); // whole track: never
    expect(shouldRefetch(part, 290, 3)).toBe(false); // inside, recent
    expect(shouldRefetch(part, 306, 3)).toBe(true); // 14 s before the end
    expect(shouldRefetch(part, 250, 1)).toBe(true); // seek back
    expect(shouldRefetch(part, 900, 1)).toBe(true); // seek forward
    expect(shouldRefetch(part, 290, 25)).toBe(true); // poll for the whole track
  });
});

describe('subtitle formats', () => {
  const st = (codec: string): PlanStream => ({ index: 3, kind: 'subtitle', codec, isDefault: false });
  const all = ['vtt', 'srt', 'ass', 'pgs'];
  it('picks the renderer from the codec and what the browser draws', () => {
    expect(subFormat(st('ass'), all)).toBe('ass');
    expect(subFormat(st('ssa'), all)).toBe('ass');
    expect(subFormat(st('subrip'), all)).toBe('vtt');
    expect(subFormat(st('hdmv_pgs_subtitle'), all)).toBe('pgs');
  });
  it('falls back to WebVTT for ASS without wasm, and has nothing for picture tracks it cannot draw', () => {
    expect(subFormat(st('ass'), ['vtt'])).toBe('vtt');
    expect(subFormat(st('hdmv_pgs_subtitle'), ['vtt'])).toBeNull();
    expect(subFormat(st('dvd_subtitle'), all)).toBeNull();
  });
  it('addresses the three file types and the fonts', () => {
    expect(subtitleFile('p1', 4, 'a+b', 'pgs')).toBe('/swiftly/v1/play/p1/subs/4.sup?sig=a%2Bb');
    expect(subtitleFile('p1', 4, 's', 'ass')).toBe('/swiftly/v1/play/p1/subs/4.ass?sig=s');
    expect(fontPath('p1', 9, 's')).toBe('/swiftly/v1/play/p1/fonts/9?sig=s');
  });
  it('names the first reason that stops the browser', () => {
    expect(unsupportedReason(['audio_codec_unsupported', 'video_codec_unsupported'])).toBe('video');
    expect(unsupportedReason(['transcoding_off', 'video_codec_unsupported'])).toBe('transcoding_off');
    expect(unsupportedReason(['video_codec_unsupported', 'transcoding_not_allowed'])).toBe('transcoding_not_allowed');
    expect(unsupportedReason([])).toBe('other');
  });
});

describe('audioRoute', () => {
  const st = (codec: string, index = 1, isDefault = true): PlanStream => ({ index, kind: 'audio', codec, isDefault });
  const chrome = { audioCodecs: ['aac', 'mp3', 'opus', 'flac'] };
  it('plays what the browser decodes itself', () => {
    expect(audioRoute([st('aac')], undefined, chrome)).toEqual({ kind: 'native' });
  });
  it('sends AC-3, E-AC-3, DTS and TrueHD through the server AAC path by default', () => {
    for (const c of ['ac3', 'eac3', 'dts', 'truehd']) expect(audioRoute([st(c)], undefined, chrome)).toEqual({ kind: 'server_aac', codec: c });
    expect(audioRoute([st('dca')], undefined, chrome)).toEqual({ kind: 'server_aac', codec: 'dts' });
  });
  it('uses the side decoder only when the browser says it has one, and only for its codecs', () => {
    expect(audioRoute([st('eac3')], undefined, { ...chrome, wasmAudio: true })).toEqual({ kind: 'side', codec: 'eac3' });
    expect(audioRoute([st('pcm_s24le')], undefined, { ...chrome, wasmAudio: true })).toEqual({ kind: 'server_aac', codec: 'pcm_s24le' });
  });
  it('follows the chosen track, else the default one', () => {
    const s = [st('aac', 1, false), st('ac3', 2, true)];
    expect(audioRoute(s, undefined, chrome).kind).toBe('server_aac');
    expect(audioRoute(s, 1, chrome).kind).toBe('native');
    expect(audioRoute([], undefined, chrome).kind).toBe('none');
  });
});

describe('audio choice needs a stream', () => {
  const streams = [
    { index: 0, kind: 'video' },
    { index: 1, kind: 'audio', isDefault: true },
    { index: 2, kind: 'audio', isDefault: false }
  ] as Parameters<typeof needsHlsFor>[1];
  it('plays the plain file only for the first track', () => {
    expect(needsHlsFor('direct_play', streams, undefined)).toBe(false);
    expect(needsHlsFor('direct_play', streams, 1)).toBe(false);
  });
  it('asks for the stream with the chosen track, even if the plan says direct_play', () => {
    expect(needsHlsFor('direct_play', streams, 2)).toBe(true);
    expect(needsHlsFor('direct_stream', streams, undefined)).toBe(true);
    expect(needsHlsFor('needs_player', streams, 2)).toBe(false);
    expect(hlsPath('i1', 's1', 'f1', 2)).toContain('AudioStreamIndex=2');
  });
  it('gives a chosen limit to picture and sound in full, also above what a line gets', () => {
    const rate = (kbps: number) => new URL(hlsPath('i1', 's1', 'f1', 1, 'transcode', 0, kbps, true), 'http://x').searchParams.get('VideoBitrate');
    expect([rate(40_000), rate(4000)]).toEqual(['39808000', '3808000']);
  });
  it('converts for the line the plan was made for, and never copies then', () => {
    const at = (kbps?: number, method = 'transcode') => new URL(hlsPath('i1', 's1', 'f1', 1, method, 0, kbps), 'http://x').searchParams;
    expect(at(4000).get('VideoCodec')).toBe('h264');
    expect(Number(at(4000).get('VideoBitrate'))).toBe(3_008_000);
    // A fast line gets no more than a converted film ever got, a very slow one still a picture.
    expect(Number(at(900_000).get('VideoBitrate'))).toBe(8_000_000);
    expect(Number(at(300).get('VideoBitrate'))).toBe(500_000);
    expect(at(4000, 'direct_stream').get('VideoCodec')).toBe('copy');
    expect(at(4000, 'direct_stream').has('VideoBitrate')).toBe(false);
    expect(planLimit('/swiftly/v1/play/s1/transcode/main.m3u8?sig=a&maxKbps=4000&audio=1')).toBe(4000);
    expect(planLimit('/swiftly/v1/play/s1/file?sig=a')).toBeUndefined();
  });
  it('copies what the plan copies, so a server with conversion off still serves a remux', () => {
    const remux = hlsPath('i1', 's1', 'f1', 2, 'direct_stream');
    expect(remux).toContain('VideoCodec=copy');
    expect(remux).toContain('AudioCodec=copy');
    const audio = hlsPath('i1', 's1', 'f1', undefined, 'remux_audio');
    expect(audio).toContain('VideoCodec=copy');
    expect(audio).toContain('AudioCodec=aac');
    expect(hlsPath('i1', 's1', 'f1', undefined, 'transcode')).not.toContain('Codec=');
    expect(hlsPath('i1', 's1', 'f1', 2, 'direct_play')).toContain('VideoCodec=copy');
  });
});

import { stallNudge } from './logic';
import { busyNext, busyWaitS, stationWaitMs, type PlayerView } from './logic';

it('a channel that went away is asked for less and less often, and not for ever', () => {
  const waits = Array.from({ length: 11 }, (_, i) => stationWaitMs(i));
  expect(waits).toEqual([2000, 4000, 8000, 16000, 32000, 60000, 60000, 60000, 60000, 60000, null]);
});

describe('stallNudge', () => {
  // hls.js way: only after playback really started, only after 3 s without progress, 3 nudges per stall at most.
  const stuck = { started: true, stalledS: 3, nudges: 0 };
  it('steps over a small hole before the first segment', () => {
    expect(stallNudge(0.000002, [[0.012, 61.952]], stuck)).toBeCloseTo(0.022);
  });
  it('nudges a playhead stuck inside a full buffer', () => {
    expect(stallNudge(0.000002, [[0.000001, 61.952]], stuck)).toBeCloseTo(0.1);
  });
  it('waits when the buffer ran dry or the hole is big', () => {
    expect(stallNudge(7.9, [[0, 8]], stuck)).toBeNull();
    expect(stallNudge(10, [[0, 8], [20, 30]], stuck)).toBeNull();
    expect(stallNudge(0, [], stuck)).toBeNull();
  });
  it('does nothing before 3 s without progress', () => {
    expect(stallNudge(5, [[0, 60]], { ...stuck, stalledS: 1 })).toBeNull();
    expect(stallNudge(5, [[0, 60]], { ...stuck, stalledS: 2.9 })).toBeNull();
    expect(stallNudge(5, [[0, 60]], { ...stuck, stalledS: 3 })).toBeCloseTo(5.1);
  });
  it('jumps a hole before the first segment at once, also before playback started (copied E-AC-3 starts 0.012 s late)', () => {
    expect(stallNudge(0.000002, [[0.012, 61.952]], { started: false, stalledS: 1, nudges: 0 })).toBeCloseTo(0.022);
  });
  it('does nothing until the playhead advanced once', () => {
    expect(stallNudge(0, [[0, 60]], { ...stuck, started: false })).toBeNull();
  });
  it('gives up after 3 nudges of one stall', () => {
    expect(stallNudge(5, [[0, 60]], { ...stuck, nudges: 2 })).toBeCloseTo(5.1);
    expect(stallNudge(5, [[0, 60]], { ...stuck, nudges: 3 })).toBeNull();
  });
});

describe('busy start (429 + Retry-After)', () => {
  it('waits the Retry-After, 3 s without one, never more than 30 s', () => {
    expect(busyWaitS(7)).toBe(7);
    expect(busyWaitS(0)).toBe(3);
    expect(busyWaitS(Number.NaN)).toBe(3);
    expect(busyWaitS(120)).toBe(30);
  });
  it('counts up to 5 waits, then gives up', () => {
    let v: PlayerView = { kind: 'loading' };
    for (let i = 1; i <= 5; i++) {
      const n = busyNext(v, 2);
      expect(n).toEqual({ kind: 'busy', attempt: i, waitS: 2 });
      v = n!;
    }
    expect(busyNext(v, 2)).toBeNull();
  });
  it('starts counting again from any other state', () => {
    expect(busyNext({ kind: 'offline' }, 0)).toEqual({ kind: 'busy', attempt: 1, waitS: 3 });
  });
});

describe('what stands behind a track', () => {
  const a = (channels?: number, codec = 'aac'): PlanStream => ({ index: 1, kind: 'audio', codec, channels, isDefault: true });
  it('names codec and channels as the app does', () => {
    expect([1, 2, 6, 8, 3].map((n) => trackTech(a(n), 'Deutsch'))).toEqual(['AAC · Mono', 'AAC · Stereo', 'AAC · 5.1', 'AAC · 7.1', 'AAC · 3 ch']);
  });
  it('says nothing about channels it does not know or the name already says', () => {
    expect(trackTech(a(), 'Deutsch')).toBe('AAC');
    expect(trackTech(a(6), 'Deutsch 5.1')).toBe('AAC');
    expect(trackTech({ index: 2, kind: 'subtitle', isDefault: false }, 'Deutsch')).toBe('');
  });
});

import { ranDry } from './logic';
describe('ranDry', () => {
  const v = { seeking: false, paused: false, currentTime: 100, duration: 7200 };
  it('is a running film without data, not a jump, a start or the end', () => {
    expect(ranDry(v, true)).toBe(true);
    expect(ranDry(v, false)).toBe(false);
    expect(ranDry({ ...v, seeking: true }, true)).toBe(false);
    expect(ranDry({ ...v, paused: true }, true)).toBe(false);
    expect(ranDry({ ...v, currentTime: 7199 }, true)).toBe(false);
  });
});

describe('a line that drops', () => {
  it('is waited for ten minutes, not one', () => {
    expect(awayWaitMs(0)).toBe(2000);
    expect(awayWaitMs(61_000)).toBe(5000);
    expect(awayWaitMs(9 * 60_000)).toBe(5000);
    expect(awayWaitMs(10 * 60_000)).toBeNull();
  });
  it('may drop again a moment later, as long as the film played on', () => {
    expect(mayRenew({ sinceMs: 20_000, playedMs: 15_000 })).toBe(true);
    expect(mayRenew({ sinceMs: 20_000, playedMs: 0 })).toBe(false);
    // A jump back is no playing on.
    expect(mayRenew({ sinceMs: 20_000, playedMs: -30_000 })).toBe(false);
    expect(mayRenew({ sinceMs: 60_000, playedMs: 0 })).toBe(true);
  });
});
