import type { ErrorNumber } from '../api/core';
import type { Item, PlanResponse, PlanStream } from '../api/types';

/** How the picture reaches the screen: the file itself (Range) or an HLS stream (hls.js or native). */
export type PlayPath = 'direct' | 'hls';

/** One state of the player screen, never loose flags. `unsupported` = the engine says this browser cannot play it, with why. */
export type PlayerView =
  | { kind: 'loading' }
  | { kind: 'offline' }
  /** The engine refused the start (429 + Retry-After): wait `waitS` seconds, then ask again. `attempt` = how many waits so far (1-based). */
  | { kind: 'busy'; attempt: number; waitS: number }
  | { kind: 'error'; message: string; /** The stream itself failed in this browser: point to the app. */ app?: boolean; /** `E201`, to look up */ number?: ErrorNumber }
  | { kind: 'unsupported'; reason: UnsupportedReason; causes: UnsupportedReason[]; plan?: PlanResponse }
  | { kind: 'ready'; plan: PlanResponse; path: PlayPath };

/** Milliseconds before a channel that went away is asked for again: longer each time, once a minute at most, null after 10 tries. */
export function stationWaitMs(tries: number): number | null {
  return tries >= 10 ? null : Math.min(60, 2 ** (tries + 1)) * 1000;
}

export const BUSY_MAX_TRIES = 5;
export const BUSY_DEFAULT_S = 3;
export const BUSY_CAP_S = 30;

/** Seconds to wait for a Retry-After of the engine: 3 s when it gave none, never more than 30 s. */
export function busyWaitS(retryAfter: number): number {
  return !Number.isFinite(retryAfter) || retryAfter <= 0 ? BUSY_DEFAULT_S : Math.min(retryAfter, BUSY_CAP_S);
}

/** The view after a refused start: another wait (attempt counts up), or null once 5 waits are used up (then the normal error shows). */
export function busyNext(view: PlayerView, retryAfter: number): Extract<PlayerView, { kind: 'busy' }> | null {
  const attempt = (view.kind === 'busy' ? view.attempt : 0) + 1;
  return attempt > BUSY_MAX_TRIES ? null : { kind: 'busy', attempt, waitS: busyWaitS(retryAfter) };
}

export type UnsupportedReason = 'video' | 'audio' | 'container' | 'hdr' | 'resolution' | 'transcoding_off' | 'transcoding_not_allowed' | 'other';

/**
 * True when the plan says this browser cannot play the file and the server will not help (no direct play, no stream
 * the player could take). The play page and the detail page's pre-check share this one rule.
 */
export function planNeedsPlayer(p: Pick<PlanResponse, 'method' | 'streams' | 'url'>, audioIndex: number | undefined): boolean {
  return !needsHlsFor(p.method, p.streams, audioIndex) && p.method !== 'direct_play' && !isHls(p.url);
}

/**
 * A film that did not play the way the plan said: the ways to leave out from now on, or null when nothing cheaper is left to give up
 * (or the film had begun to play: then it is the line or the file, not the way). `tried` = what was left out so far.
 */
export function nextWay(p: Pick<PlanResponse, 'method' | 'url' | 'optimized'>, tried: string[], started: boolean, live: boolean): string[] | null {
  if (live || started || p.optimized || !['direct_play', 'direct_stream', 'remux_audio'].includes(p.method) || tried.includes(p.method)) return null;
  return [...tried, p.method];
}

/** Every cause that stops this browser, without the switch: `transcoding_off` and `transcoding_not_allowed` say why the server does not help. */
export function unsupportedCauses(reasons: string[]): UnsupportedReason[] {
  const map: Record<string, UnsupportedReason> = { video_codec_unsupported: 'video', hdr_unsupported: 'hdr', dolby_vision_unconvertible: 'hdr', resolution_too_high: 'resolution', audio_codec_unsupported: 'audio', container_unsupported: 'container' };
  return [...new Set(reasons.map((r) => map[r]).filter((x): x is UnsupportedReason => !!x))];
}

/** The first thing that stops this browser, from the engine's reasons, as one word the UI has a text for. */
export function unsupportedReason(reasons: string[]): UnsupportedReason {
  const order: [string, UnsupportedReason][] = [
    ['transcoding_off', 'transcoding_off'],
    ['transcoding_not_allowed', 'transcoding_not_allowed'],
    ['video_codec_unsupported', 'video'],
    ['hdr_unsupported', 'hdr'],
    ['dolby_vision_unconvertible', 'hdr'],
    ['resolution_too_high', 'resolution'],
    ['audio_codec_unsupported', 'audio'],
    ['container_unsupported', 'container']
  ];
  return order.find(([r]) => reasons.includes(r))?.[1] ?? 'other';
}

/** The number for "your browser can't play this" (docs/error-codes.json); none where the cause is not known. */
export function unsupportedNumber(r: UnsupportedReason): ErrorNumber | undefined {
  return r === 'other' ? undefined : { id: r === 'transcoding_off' ? 'E302' : r === 'transcoding_not_allowed' ? 'E303' : 'E304', page: true };
}

/** The subtitle of the screen: one state, never `loading` + `failed` + `track?` flags. */
export type SubState =
  | { kind: 'off' }
  | { kind: 'loading'; index: number; format: SubFormat }
  | { kind: 'on'; index: number; format: SubFormat }
  | { kind: 'failed'; index: number };

/** What draws a subtitle: the browser's own cue renderer, JASSUB (ASS) or libpgs (PGS). */
export type SubFormat = 'vtt' | 'ass' | 'pgs';

const PGS = ['hdmv_pgs_subtitle', 'pgssub', 'pgs'];
const ASS = ['ass', 'ssa'];

/**
 * How a track would be drawn here, or `null` when this browser cannot show it (VobSub and friends).
 * `drawn` = the capabilities the browser sent (`ass`, `pgs` need wasm and a worker).
 */
export function subFormat(s: PlanStream, drawn: string[]): SubFormat | null {
  const codec = (s.codec ?? '').toLowerCase();
  if (PGS.includes(codec)) return drawn.includes('pgs') ? 'pgs' : null;
  if (IMAGE_SUBS.includes(codec)) return null;
  if (ASS.includes(codec)) return drawn.includes('ass') ? 'ass' : 'vtt';
  return 'vtt';
}

/** `.vtt`, `.ass` or `.sup` address of a subtitle track of the play session. */
export const subtitleFile = (playSessionId: string, index: number, sig: string, format: SubFormat) =>
  `/swiftly/v1/play/${playSessionId}/subs/${index}.${format === 'pgs' ? 'sup' : format}?sig=${encodeURIComponent(sig)}`;
/** A font attached to the file. */
export const fontPath = (playSessionId: string, index: number, sig: string) =>
  `/swiftly/v1/play/${playSessionId}/fonts/${index}?sig=${encodeURIComponent(sig)}`;

const IMAGE_SUBS = ['hdmv_pgs_subtitle', 'pgssub', 'pgs', 'dvd_subtitle', 'dvdsub', 'dvb_subtitle', 'xsub', 'vobsub'];
/** Text subtitles come as WebVTT from the engine; picture subtitles would need burning in. */
export const isTextSub = (s: PlanStream): boolean => s.kind === 'subtitle' && !IMAGE_SUBS.includes((s.codec ?? '').toLowerCase());

/** One press on an arrow, an arrow key or a double click on a side jumps this far (the app's default, both ways). */
export const SKIP_S = 10;

/** `1:02:03` or `2:03` from milliseconds, begun seconds are not counted (app: `PlayTime.text`); with `left` a minus sign in front. */
export function clock(ms: number, left = false): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const body = h > 0 ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`;
  return left ? `−${body}` : body;
}

/** Wall-clock time when the film ends, `21:14`. */
export function endsAt(remainingMs: number, now = new Date()): string {
  const d = new Date(now.getTime() + Math.max(0, remainingMs));
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

const ISO3: Record<string, string> = { deu: 'de', ger: 'de', eng: 'en', fra: 'fr', fre: 'fr', spa: 'es', ita: 'it', jpn: 'ja', por: 'pt', rus: 'ru', zho: 'zh', chi: 'zh', kor: 'ko', nld: 'nl', dut: 'nl', pol: 'pl', tur: 'tr' };

/** Display name of an audio or subtitle track: its title, else its language, else its number. */
export function trackName(s: PlanStream, n: number, lang: string): string {
  if (s.title) return s.title;
  if (s.language) {
    const code = s.language.length === 3 ? (ISO3[s.language.toLowerCase()] ?? s.language) : s.language;
    try {
      const name = new Intl.DisplayNames([lang], { type: 'language' }).of(code);
      if (name) return name;
    } catch {
      /* unknown code: fall through */
    }
    return s.language.toUpperCase();
  }
  return String(n);
}

/** The signature of a plan's address; subtitle files of the same play session use it too. */
export function sigOf(planUrl: string): string {
  return new URL(planUrl, 'http://x').searchParams.get('sig') ?? '';
}
/** `startMs` tells the engine where to read a track it has not extracted yet (the playhead). */
export const subtitlePath = (playSessionId: string, index: number, sig: string, startMs?: number) =>
  `/swiftly/v1/play/${playSessionId}/subs/${index}.vtt?sig=${encodeURIComponent(sig)}` + (startMs ? `&start=${Math.max(0, Math.round(startMs))}` : '');

/** The part of the track an answer covers: the engine sends `X-Subtitle-Partial: from-to` (seconds) while it still reads the file. */
export type SubRange = { from: number; to: number };
export function parsePartial(header: string | null): SubRange | null {
  const m = /^(\d+)-(\d+)$/.exec((header ?? '').trim());
  return m ? { from: Number(m[1]), to: Number(m[2]) } : null;
}

/** Seconds before the end of the loaded part at which the next part is asked for. */
export const SUB_REFETCH_MARGIN_S = 15;
/** While only a part is loaded, ask again this often: the whole track may be ready by then. */
export const SUB_POLL_S = 20;

/**
 * Whether a track that came as a part should be fetched again: the playhead left the loaded part
 * (it ran towards its end, or a seek went before it or past it), or it is time to look whether the
 * whole track is there. A whole track (`range` null) is never fetched again.
 */
export function shouldRefetch(range: SubRange | null, timeS: number, sinceFetchS: number): boolean {
  if (!range) return false;
  if (timeS < range.from || timeS > range.to - SUB_REFETCH_MARGIN_S) return true;
  return sinceFetchS >= SUB_POLL_S;
}

export const isHls = (url: string) => new URL(url, 'http://x').pathname.endsWith('.m3u8');

/** Episodes of a series in play order. */
export function ordered(eps: Item[]): Item[] {
  return [...eps].sort((a, b) => (a.seasonNumber ?? 0) - (b.seasonNumber ?? 0) || (a.episodeNumber ?? 0) - (b.episodeNumber ?? 0));
}

/** How long a watched title that was started again can be resumed (the engine's WATCHED_AGAIN_MS). */
const WATCHED_AGAIN_MS = 60 * 24 * 3600 * 1000;

/** The place in a title. In a watched one it counts only when it was played again lately: older places come from an import. */
export function placeMs(ud: Item['userData'], now = Date.now()): number {
  if (!ud || (ud.played && (ud.lastPlayedAt ?? 0) < now - WATCHED_AGAIN_MS)) return 0;
  return ud.positionMs;
}

/** The version the place was reached in, when that is a longer or shorter cut than the title says. */
export const placeFile = (item: Item) => (placeMs(item.userData) > 0 ? item.files?.find((f) => f.id === item.userData?.positionFileId) : undefined);
/** How long what the place belongs to is: minute 100 is not the end of a long cut. */
export const placeRunMs = (item: Item): number | undefined => placeFile(item)?.durationMs ?? item.runtimeMs;

/** Under 30 s in, or past 95 % does not count as "resume": start from the top. */
export function resumeMs(item: Item): number {
  const pos = placeMs(item.userData);
  const run = placeRunMs(item) ?? 0;
  if (pos < 30_000 || (run > 0 && pos > run * 0.95)) return 0;
  return pos;
}

/** These methods have no file to hand over: the engine makes an HLS stream of it (Jellyfin route `master.m3u8`). */
export const needsHls = (method: string) => method === 'direct_stream' || method === 'remux_audio' || method === 'transcode';

/**
 * A chosen audio track other than the file's first one cannot come from the plain file (it plays the default
 * track only): it needs the HLS stream, which maps that track. Also when an older engine still says `direct_play`.
 */
export function needsHlsFor(method: string, streams: PlanStream[], audioIndex: number | undefined): boolean {
  if (needsHls(method)) return true;
  if (method !== 'direct_play' || audioIndex === undefined) return false;
  const first = streams.find((s) => s.kind === 'audio');
  return !!first && first.index !== audioIndex;
}

/**
 * What the plan already decided per stream, as HLS codec names. Without them the engine converts any video a
 * generic browser may not know (HEVC), which a server with conversion off refuses, although the plan said copy.
 */
export function hlsCodecs(method: string | undefined): { video?: 'copy'; audio?: 'copy' | 'aac' } {
  if (method === 'direct_play' || method === 'direct_stream') return { video: 'copy', audio: 'copy' };
  if (method === 'remux_audio') return { video: 'copy', audio: 'aac' };
  return {};
}

/** The limit a plan converts for, in kbit/s: the measured line, or less where the server allows less. The address of a converted film names it. */
export function planLimit(url: string): number | undefined {
  return Number(new URL(url, 'http://x').searchParams.get('maxKbps')) || undefined;
}

/** What the engine gives a converted picture when nobody names a limit (its DEFAULT_VIDEO_BITRATE). */
const PICTURE_BPS = 8_000_000;
const SOUND_BPS = 192_000;
/** The picture's part of a line, in bit/s: a fifth stays free for the peaks, and the sound has its own. */
const pictureBps = (kbps: number): number => Math.min(PICTURE_BPS, Math.max(500_000, Math.round(kbps * 800) - SOUND_BPS));

/**
 * The HLS address for a plan. With the plan's method the streams the browser takes are copied; without it the
 * engine picks copy or convert per stream.
 * Segments cannot send a header; the session cookie (same origin, GET only) authorizes them, so no token is in the address.
 * `startMs`: where the film begins; the engine starts reading there at once.
 * `maxKbps`: what the line carries (`planLimit`). A converted film keeps to it; the engine would copy an H.264 picture as it is.
 * `chosen`: a person named that limit, so picture and sound take all of it.
 */
export function hlsPath(itemId: string, playSessionId: string, fileId: string, audioIndex?: number, method?: string, startMs?: number, maxKbps?: number, chosen = false): string {
  const q = new URLSearchParams({ MediaSourceId: fileId, PlaySessionId: playSessionId });
  if (audioIndex !== undefined) q.set('AudioStreamIndex', String(audioIndex));
  const c = hlsCodecs(method);
  if (c.video) q.set('VideoCodec', c.video);
  if (c.audio) q.set('AudioCodec', c.audio);
  if (method === 'transcode' && maxKbps) {
    q.set('VideoCodec', 'h264');
    q.set('VideoBitrate', String(chosen ? maxKbps * 1000 - SOUND_BPS : pictureBps(maxKbps)));
  }
  if (startMs !== undefined) q.set('StartMs', String(Math.max(0, Math.round(startMs))));
  return `videos/${itemId}/master.m3u8?${q}`;
}

/** Codecs the experimental side-audio decoder knows (FFmpeg LGPL build, `web/decoders`). */
export const SIDE_AUDIO_CODECS = ['ac3', 'eac3', 'dts', 'truehd', 'mlp'] as const;

/**
 * How the sound of the chosen track reaches the speakers, as one state:
 * `native` = the browser decodes it; `server_aac` = the server converts only the audio to AAC and copies the
 * picture (the path that always works); `side` = the experimental decoder in the page.
 */
export type AudioRoute = { kind: 'native' | 'none' } | { kind: 'server_aac'; codec: string } | { kind: 'side'; codec: string };

/** The word the browser's capability list uses for a codec name of ffprobe (`dca` is DTS). */
const codecWord = (c: string | undefined): string => {
  const w = (c ?? '').toLowerCase();
  return w === 'dca' ? 'dts' : w === 'e-ac-3' ? 'eac3' : w === 'ac-3' ? 'ac3' : w;
};

/** Chooses the route from what the browser said it can play (`caps.ts`) and the track in use. */
export function audioRoute(streams: PlanStream[], audioIndex: number | undefined, caps: { audioCodecs: string[]; wasmAudio?: boolean }): AudioRoute {
  const audios = streams.filter((s) => s.kind === 'audio');
  const cur = audios.find((a) => a.index === audioIndex) ?? audios.find((a) => a.isDefault) ?? audios[0];
  if (!cur) return { kind: 'none' };
  const codec = codecWord(cur.codec);
  if (caps.audioCodecs.includes(codec)) return { kind: 'native' };
  if (caps.wasmAudio && (SIDE_AUDIO_CODECS as readonly string[]).includes(codec)) return { kind: 'side', codec };
  return { kind: 'server_aac', codec };
}

/** How a codec is written for people (app: TechDetails.swift `codecNameValue`). */
const CODEC_NAMES: Record<string, string> = {
  h264: 'H.264', avc: 'H.264', hevc: 'HEVC', h265: 'HEVC', mpeg2video: 'MPEG-2', vc1: 'VC-1', aac_latm: 'AAC',
  ac3: 'AC-3', eac3: 'E-AC-3', dca: 'DTS', dtshd: 'DTS-HD', truehd: 'TrueHD', opus: 'Opus',
  hdmv_pgs_subtitle: 'PGS', pgssub: 'PGS', dvd_subtitle: 'VobSub', dvdsub: 'VobSub', subrip: 'SRT', srt: 'SRT', ssa: 'ASS',
  mov_text: 'MOV-Text', webvtt: 'WebVTT', vtt: 'WebVTT', ttml: 'TTML', stpp: 'TTML', dvbsub: 'DVB', dvb_subtitle: 'DVB'
};
export const codecLabel = (c: string): string => CODEC_NAMES[c.toLowerCase()] ?? c.toUpperCase();

/** 6 channels are "5.1", as on the box (app: `TechDetails.channelWord`). */
export const channelWord = (n?: number): string => (!n || n < 0 ? '' : n === 1 ? 'Mono' : n === 2 ? 'Stereo' : n === 6 ? '5.1' : n === 8 ? '7.1' : `${n} ch`);

/** What stands behind a track's name: "AAC · 5.1". A name that already says the channels keeps it to itself. */
export function trackTech(s: PlanStream, name: string): string {
  const ch = s.kind === 'audio' ? channelWord(s.channels) : '';
  return [s.codec && codecLabel(s.codec), name.includes(ch) ? '' : ch].filter(Boolean).join(' · ');
}

/** The side-audio address of track `index` of a play session (same signature as the file). */
export const audioFile = (playSessionId: string, index: number, sig: string) => `/swiftly/v1/play/${playSessionId}/audio/${index}?sig=${encodeURIComponent(sig)}`;

/** What the stall watch knows: playback advanced once, seconds without progress, nudges already made in this stall. */
export type StallState = { started: boolean; stalledS: number; nudges: number };
export const STALL_AFTER_S = 3;
export const STALL_MAX_NUDGES = 3;

/**
 * Where to move a playhead that stands still while playing (seconds), or null. Safari's native HLS can stay
 * with a minute of media buffered; a small nudge forward or a jump over a small hole starts it, the way hls.js
 * and Shaka recover such stalls: only after playback really started, only after 3 s without progress, and at
 * most 3 nudges per stall (each nudge makes Safari refetch segments, so a stall must not be nudged every second).
 * Null when the buffer simply ran dry (waiting for data).
 */
export function stallNudge(t: number, ranges: Array<[number, number]>, st: StallState, maxGap = 2): number | null {
  if (st.stalledS < 1 || st.nudges >= STALL_MAX_NUDGES) return null;
  const inside = ranges.find(([s, e]) => t >= s && t < e);
  if (inside) return st.started && st.stalledS >= STALL_AFTER_S && inside[1] - t > 1 ? t + 0.1 : null;
  // A small hole ahead (a first segment that starts a few ms late) is jumped at once, as hls.js does at start.
  const next = ranges.find(([s]) => s > t && s - t <= maxGap);
  return next ? next[0] + 0.01 : null;
}

/** A running film that ran out of data (the `waiting` event); a jump, the start and the last seconds are none. */
export const ranDry = (v: Pick<HTMLVideoElement, 'seeking' | 'paused' | 'currentTime' | 'duration'>, started: boolean): boolean =>
  started && !v.seeking && !v.paused && !(v.duration - v.currentTime < 2);

/** How long a running film asks for a server that does not answer before the page gives up: a restarted router, a tunnel, an update. */
const AWAY_MS = 10 * 60_000;
/** The wait before it is asked again, `sinceMs` after the film lost it; null: enough. */
export const awayWaitMs = (sinceMs: number): number | null => (sinceMs >= AWAY_MS ? null : sinceMs < 60_000 ? 2000 : 5000);
/** May the film get another new session? A moment after the last one only when it has played on since: at the same place the file itself is the trouble. */
export const mayRenew = (o: { sinceMs: number; playedMs: number }): boolean => o.sinceMs >= 60_000 || o.playedMs >= 5000;
