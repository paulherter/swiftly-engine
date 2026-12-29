// Chromecast rules, plain values only: when the button exists, what a cast device can play, the media it is
// told to load, and the one state machine of a cast session. The SDK calls live in session.svelte.ts.
// Logic after what jellyfin-web's chromecastPlayer does: the Default Media Receiver gets a plain address
// (MP4, HLS or audio file) that it fetches itself, plus VTT text tracks; the sender only remote-controls it.
import type { PlanStream } from '../api/types';

/** The one state of a cast session. `unavailable` = no button at all. */
export type CastState =
  | { kind: 'unavailable' }
  | { kind: 'ready' }
  | { kind: 'connecting' }
  | { kind: 'casting'; device: string; positionMs: number; durationMs: number; paused: boolean; buffering: boolean; volume: number; muted: boolean }
  | { kind: 'error'; reason: CastProblem };

/** Why a cast did not start; each has one text. */
export type CastProblem = 'unplayable' | 'unreachable' | 'failed';

export type CastEvent =
  | { type: 'sdk'; ok: boolean }
  | { type: 'request' }
  | { type: 'connected'; device: string; positionMs: number; durationMs: number; volume: number; muted: boolean }
  | { type: 'remote'; positionMs?: number; durationMs?: number; paused?: boolean; buffering?: boolean; volume?: number; muted?: boolean }
  | { type: 'ended' }
  | { type: 'problem'; reason: CastProblem }
  | { type: 'dismiss' };

export function castReduce(s: CastState, e: CastEvent): CastState {
  switch (e.type) {
    case 'sdk':
      return s.kind === 'unavailable' ? (e.ok ? { kind: 'ready' } : s) : s;
    case 'request':
      return s.kind === 'ready' || s.kind === 'error' ? { kind: 'connecting' } : s;
    case 'connected':
      return s.kind === 'connecting' || s.kind === 'ready'
        ? { kind: 'casting', device: e.device, positionMs: e.positionMs, durationMs: e.durationMs, paused: false, buffering: true, volume: e.volume, muted: e.muted }
        : s;
    case 'remote':
      return s.kind === 'casting' ? { ...s, ...Object.fromEntries(Object.entries(e).filter(([k, v]) => k !== 'type' && v !== undefined)) } : s;
    case 'ended':
      return s.kind === 'casting' || s.kind === 'connecting' ? { kind: 'ready' } : s;
    case 'problem':
      return s.kind === 'unavailable' ? s : { kind: 'error', reason: e.reason };
    case 'dismiss':
      return s.kind === 'error' ? { kind: 'ready' } : s;
  }
}

/** The button shows for every state but `unavailable`. */
export const castButtonShown = (s: CastState) => s.kind !== 'unavailable';

/** What this browser needs: Chromium (Chrome, Edge, Brave ...) on a secure page. Every iOS browser is WebKit and has no sender. */
export function castCapable(env: { userAgent: string; secure: boolean }): boolean {
  const ua = env.userAgent;
  if (!env.secure) return false;
  if (/CriOS|FxiOS|EdgiOS|iPhone|iPad|iPod/.test(ua)) return false;
  return /Chrome\//.test(ua) && !/Firefox\//.test(ua);
}

/** The device cannot reach a server that is called by a loopback name; it would ask itself. */
export function reachableByDevice(address: string): boolean {
  try {
    const h = new URL(address).hostname.replace(/^\[|\]$/g, '');
    return !(h === 'localhost' || h === '::1' || h === '0.0.0.0' || /^127\./.test(h) || h.endsWith('.localhost'));
  } catch {
    return false;
  }
}

// What the Default Media Receiver plays on every Chromecast generation (the safe subset, not the newest hardware).
const CAST_VIDEO = ['h264', 'avc', 'avc1'];
const CAST_AUDIO = ['aac', 'mp3', 'opus', 'flac'];
const CAST_CONTAINERS = ['mp4', 'm4v', 'mov'];

/** What the plan says, reduced to what the cast decision reads. */
export interface CastPlanInput {
  /** The plan's own address (signed, relative or absolute). */
  url: string;
  container: string;
  streams: PlanStream[];
  /** The audio track the plan plays. */
  audioIndex?: number;
  /** The page would have to ask the engine for an HLS stream of its own (a chosen track, a method the file cannot do). */
  needsHls: boolean;
}

export type CastPlayable = { ok: true; contentType: string; hls: boolean } | { ok: false; reason: 'unplayable' };

const isHlsUrl = (u: string) => /\.m3u8(\?|$)/i.test(new URL(u, 'http://x').pathname + new URL(u, 'http://x').search);

/** Can the receiver play what this plan hands out? The server's own HLS (h264/AAC) always; a direct file by container and codecs. */
export function castPlayable(p: CastPlanInput): CastPlayable {
  if (isHlsUrl(p.url)) return { ok: true, contentType: 'application/x-mpegURL', hls: true };
  if (p.needsHls) return { ok: false, reason: 'unplayable' };
  const containers = p.container.toLowerCase().split(/[,\s]+/);
  if (!containers.some((c) => CAST_CONTAINERS.includes(c))) return { ok: false, reason: 'unplayable' };
  const video = p.streams.find((s) => s.kind === 'video');
  if (video && !CAST_VIDEO.includes((video.codec ?? '').toLowerCase())) return { ok: false, reason: 'unplayable' };
  const audios = p.streams.filter((s) => s.kind === 'audio');
  const audio = audios.find((s) => s.index === p.audioIndex) ?? audios[0];
  if (audio && !CAST_AUDIO.includes((audio.codec ?? '').toLowerCase())) return { ok: false, reason: 'unplayable' };
  return { ok: true, contentType: 'video/mp4', hls: false };
}

/** A song: the receiver plays the file when its mime is one of these. */
export function castAudioPlayable(plan: { canPlayInBrowser: boolean; url?: string; mime: string; codec?: string }): boolean {
  if (!plan.canPlayInBrowser || !plan.url) return false;
  if (/mpegurl/i.test(plan.mime)) return true;
  const codec = (plan.codec ?? '').toLowerCase();
  if (codec) return CAST_AUDIO.includes(codec);
  return /^audio\/(mp4|mpeg|aac|mp3|ogg|opus|flac|x-flac)$/i.test(plan.mime);
}

/** A text track the receiver loads as WebVTT. */
export interface CastTrack {
  id: number;
  url: string;
  language?: string;
  name?: string;
}

/** Everything a cast load needs, in plain values (no SDK classes, so a test can read it). */
export interface CastMedia {
  url: string;
  contentType: string;
  live: boolean;
  title: string;
  subtitle?: string;
  startMs: number;
  durationMs?: number;
  tracks: CastTrack[];
  activeTrackIds: number[];
}

const absolute = (path: string, toAbsolute: (p: string) => string) => (/^https?:\/\//i.test(path) ? path : toAbsolute(path));

export interface BuildInput {
  playable: Extract<CastPlayable, { ok: true }> | { ok: true; contentType: string; hls?: boolean };
  url: string;
  title: string;
  subtitle?: string;
  startMs: number;
  durationMs?: number;
  /** The shown text track (index in the file), if any, and where its WebVTT address is. */
  subtitle_track?: { index: number; path: string; language?: string; name?: string };
  toAbsolute: (path: string) => string;
}

/** The load request for the receiver; `null` when its address is one the device cannot reach. */
export function buildCastMedia(i: BuildInput): CastMedia | { problem: 'unreachable' } {
  const url = absolute(i.url, i.toAbsolute);
  if (!reachableByDevice(url)) return { problem: 'unreachable' };
  const tracks: CastTrack[] = i.subtitle_track
    ? [{ id: i.subtitle_track.index + 1, url: absolute(i.subtitle_track.path, i.toAbsolute), language: i.subtitle_track.language, name: i.subtitle_track.name }]
    : [];
  return {
    url,
    contentType: i.playable.contentType,
    live: false,
    title: i.title,
    subtitle: i.subtitle,
    startMs: Math.max(0, Math.round(i.startMs)),
    durationMs: i.durationMs,
    tracks,
    activeTrackIds: tracks.map((x) => x.id)
  };
}

/** The server hears the place every 10 s (as the browser player does), and at once when play/pause flips. */
export const CAST_REPORT_EVERY_MS = 10_000;
export function reportDue(lastAt: number, now: number, pausedChanged: boolean): boolean {
  return pausedChanged || now - lastAt >= CAST_REPORT_EVERY_MS;
}

/** The place to continue with in the browser after a disconnect; the device's last one, kept inside the file. */
export function resumeAt(positionMs: number, durationMs: number): number {
  const p = Math.max(0, positionMs);
  return durationMs > 0 ? Math.min(p, Math.max(0, durationMs - 1000)) : p;
}
