import { describe, expect, it } from 'vitest';
import { buildCaps, fallbackSupport, type Support } from './caps';

const chrome = (): Support => ({
  containers: { mp4: true, webm: true, mkv: false },
  video: { h264: { main: true, ten: true }, hevc: { main: true, ten: false }, vp9: { main: true, ten: true }, av1: { main: true, ten: true } },
  audio: { aac: true, mp3: true, ac3: false, eac3: false, opus: true, flac: true },
  mse: true,
  hdr: false,
  softwareDecode: true,
  wasm: true,
  workers: true
});

describe('buildCaps', () => {
  it('names the codecs that play in 8 bit only', () => {
    const c = buildCaps(chrome());
    expect(c.videoCodecs).toEqual(['h264', 'hevc', 'vp9', 'av1']);
    expect(c.eightBitCodecs).toEqual(['hevc']);
    expect(c.audioCodecs).toEqual(['aac', 'mp3', 'opus', 'flac']);
    expect(c.containers).toEqual(['mp4', 'm4v', 'webm']);
  });
  it('offers ASS and PGS only where wasm and workers exist', () => {
    expect(buildCaps(chrome()).subtitles).toEqual(['vtt', 'srt', 'ass', 'pgs']);
    expect(buildCaps({ ...chrome(), wasm: false }).subtitles).toEqual(['vtt', 'srt']);
  });
  it('says what it can do in software, and that side audio is not there yet', () => {
    const c = buildCaps(chrome());
    expect([c.mse, c.swVideo, c.maxSwHeight, c.wasmAudio]).toEqual([true, true, 1080, false]);
    expect(buildCaps({ ...chrome(), sideAudio: true }).wasmAudio).toBe(true);
    expect(buildCaps({ ...chrome(), softwareDecode: false }).maxSwHeight).toBeUndefined();
  });
  it('names the codecs of a Matroska file and of a stream where they are fewer', () => {
    const c = buildCaps({ ...chrome(), audioInMkv: { ...chrome().audio, mp3: false, flac: false }, audioInStream: { ...chrome().audio, mp3: true }, videoInStream: { h264: true, hevc: true, vp9: false, av1: true } });
    expect([c.mkvAudioCodecs, c.streamAudioCodecs, c.streamVideoCodecs]).toEqual([['aac', 'opus'], ['aac', 'opus', 'flac'], ['h264', 'hevc', 'av1']]);
    expect(JSON.parse(JSON.stringify(buildCaps(chrome())))).not.toHaveProperty('mkvAudioCodecs');
  });
  it('the fallback plays H.264/AAC in MP4 and nothing else', () => {
    const c = buildCaps(fallbackSupport());
    expect([c.videoCodecs, c.audioCodecs, c.subtitles]).toEqual([['h264'], ['aac', 'mp3'], ['vtt', 'srt']]);
  });
});
