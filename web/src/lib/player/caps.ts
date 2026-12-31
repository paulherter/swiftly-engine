// What this browser can really play, found out once per session (R9 7.1). The engine picks the way
// to play from it; nothing here guesses from the user agent.
import type { Capabilities } from '../api/types';
import { sideAudioAvailable } from './engine/sideaudio/availability';

/** Raw answers of the browser. `buildCaps` turns them into the plan request; it is pure so tests can feed it. */
export interface Support {
  containers: { mp4: boolean; webm: boolean; mkv: boolean };
  /** Per codec: plays the common profile / plays the 10-bit profile. */
  video: Record<'h264' | 'hevc' | 'vp9' | 'av1', { main: boolean; ten: boolean }>;
  audio: Record<'aac' | 'mp3' | 'ac3' | 'eac3' | 'opus' | 'flac', boolean>;
  mse: boolean;
  /** An HDR picture (PQ, Rec.2020) decodes AND the screen shows it. */
  hdr: boolean;
  /** Some decoder the browser offers is not hardware (not power efficient). */
  softwareDecode: boolean;
  /** WebAssembly, workers and a canvas: what JASSUB and libpgs need. */
  wasm: boolean;
  workers: boolean;
  maxHeight?: number;
  /** The experimental side-audio path can run: setting on, decoder file present, isolation and worklets there. */
  sideAudio?: boolean;
}

export function buildCaps(s: Support): Capabilities {
  const v = s.video;
  // A codec counts only when both its 8-bit and 10-bit profile play: the engine knows a file's codec,
  // not always its bit depth, and a 10-bit file on a 8-bit-only decoder is a black picture.
  const both = (c: { main: boolean; ten: boolean }) => c.main && c.ten;
  const drawsSubs = s.wasm && s.workers;
  return {
    containers: ['mp4', 'm4v', ...(s.containers.webm ? ['webm'] : []), ...(s.containers.mkv ? ['mkv', 'matroska'] : [])],
    videoCodecs: [...(v.h264.main ? ['h264'] : []), ...(both(v.hevc) ? ['hevc'] : []), ...(both(v.vp9) ? ['vp9'] : []), ...(both(v.av1) ? ['av1'] : [])],
    audioCodecs: (Object.keys(s.audio) as (keyof Support['audio'])[]).filter((k) => s.audio[k]),
    subtitles: ['vtt', 'srt', ...(drawsSubs ? ['ass', 'pgs'] : [])],
    maxHeight: s.maxHeight,
    hdr: s.hdr,
    dv: false,
    mse: s.mse,
    swVideo: s.softwareDecode,
    maxSwHeight: s.softwareDecode ? 1080 : undefined,
    wasmAudio: s.sideAudio === true
  };
}

const VIDEO_PROBES = {
  h264: { main: 'video/mp4; codecs="avc1.640028"', ten: 'video/mp4; codecs="avc1.640028"' },
  hevc: { main: 'video/mp4; codecs="hvc1.1.6.L153.B0"', ten: 'video/mp4; codecs="hvc1.2.4.L153.B0"' },
  vp9: { main: 'video/webm; codecs="vp09.00.10.08"', ten: 'video/webm; codecs="vp09.02.10.10"' },
  av1: { main: 'video/mp4; codecs="av01.0.08M.08"', ten: 'video/mp4; codecs="av01.0.12M.10"' }
} as const;

const AUDIO_PROBES = {
  aac: 'audio/mp4; codecs="mp4a.40.2"',
  mp3: 'audio/mpeg',
  ac3: 'audio/mp4; codecs="ac-3"',
  eac3: 'audio/mp4; codecs="ec-3"',
  opus: 'audio/webm; codecs="opus"',
  flac: 'audio/mp4; codecs="flac"'
} as const;

async function decodes(contentType: string, hdr = false): Promise<{ ok: boolean; efficient: boolean }> {
  const mc = typeof navigator !== 'undefined' ? navigator.mediaCapabilities : undefined;
  if (mc?.decodingInfo) {
    try {
      const r = await mc.decodingInfo({
        type: 'media-source',
        video: {
          contentType,
          width: hdr ? 3840 : 1920,
          height: hdr ? 2160 : 1080,
          bitrate: hdr ? 25_000_000 : 8_000_000,
          framerate: 24,
          ...(hdr ? { colorGamut: 'rec2020', transferFunction: 'pq', hdrMetadataType: 'smpteSt2086' } : {})
        } as VideoConfiguration
      });
      return { ok: r.supported, efficient: r.powerEfficient };
    } catch {
      /* a browser that throws here is asked the old way below */
    }
  }
  const v = document.createElement('video');
  return { ok: v.canPlayType(contentType) !== '', efficient: true };
}

let cached: Promise<Capabilities> | null = null;

/** The plan request's capabilities. Probed once, then cached for the session. */
export function probeCaps(): Promise<Capabilities> {
  cached ??= probe().catch(() => {
    cached = null;
    return buildCaps(fallbackSupport());
  });
  return cached;
}

/** Without any probe: what every browser plays. */
export function fallbackSupport(): Support {
  return {
    containers: { mp4: true, webm: false, mkv: false },
    video: { h264: { main: true, ten: false }, hevc: { main: false, ten: false }, vp9: { main: false, ten: false }, av1: { main: false, ten: false } },
    audio: { aac: true, mp3: true, ac3: false, eac3: false, opus: false, flac: false },
    mse: false,
    hdr: false,
    softwareDecode: false,
    wasm: false,
    workers: false
  };
}

async function probe(): Promise<Capabilities> {
  const el = document.createElement('video');
  const can = (t: string) => el.canPlayType(t) !== '';
  const video = {} as Support['video'];
  let soft = false;
  // HDR needs the picture to decode in PQ and the screen to be an HDR one.
  const screenHdr = typeof matchMedia === 'function' && matchMedia('(dynamic-range: high)').matches;
  // Everything is asked at once: the first film waits for these answers.
  const [hdrPlays, sideAudio] = await Promise.all([
    screenHdr ? decodes(VIDEO_PROBES.hevc.ten, true).then((r) => r.ok) : false,
    sideAudioAvailable(),
    ...(Object.entries(VIDEO_PROBES) as [keyof Support['video'], { main: string; ten: string }][]).map(async ([name, p]) => {
      const [m, t] = await Promise.all([decodes(p.main), p.ten === p.main ? null : decodes(p.ten)]);
      video[name] = { main: m.ok, ten: t ? t.ok : m.ok };
      if ((m.ok && !m.efficient) || (t?.ok && !t.efficient)) soft = true;
    })
  ]);
  const audio = {} as Support['audio'];
  for (const [name, type] of Object.entries(AUDIO_PROBES) as [keyof Support['audio'], string][]) audio[name] = can(type) || ('MediaSource' in window && MediaSource.isTypeSupported(type));
  return buildCaps({
    containers: { mp4: true, webm: can('video/webm'), mkv: can('video/x-matroska') },
    video,
    audio,
    mse: 'MediaSource' in window || 'ManagedMediaSource' in window,
    hdr: hdrPlays,
    softwareDecode: soft,
    wasm: typeof WebAssembly === 'object',
    workers: typeof Worker === 'function' && typeof HTMLCanvasElement !== 'undefined',
    maxHeight: undefined,
    sideAudio
  });
}
