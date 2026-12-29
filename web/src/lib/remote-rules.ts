// What the devices of a person say on `/events` (`sessions`), and what the mini player and "Abspielen auf" make of it.
import type { SignName } from './parts/Sign.svelte';

export type RemotePlaying = {
  itemId: string;
  kind?: string;
  title?: string;
  seasonNumber?: number;
  episodeNumber?: number;
  runtimeMs?: number;
  positionMs: number;
  startedAt: number;
  paused: boolean;
};
export type RemoteDevice = {
  id?: string;
  /** of this person; an administrator also hears of the devices of others */
  own?: boolean;
  /** this browser */
  current?: boolean;
  /** connected and takes commands */
  controllable?: boolean;
  /** starts a film sent to it; a browser says no: it needs a click for the sound */
  takesPlay?: boolean;
  deviceName: string;
  app?: string;
  nowPlaying?: RemotePlaying;
};
export type Target = RemoteDevice & { id: string };

const reachable = (l: RemoteDevice[]): Target[] => l.filter((d): d is Target => !!d.id && !!d.own && !d.current && !!d.controllable);
/** The devices "Abspielen auf" offers: mine, not this browser, reachable now, and a film sent there starts. */
export const targets = (l: RemoteDevice[]): Target[] => reachable(l).filter((d) => d.takesPlay !== false);

/** The device the mini player stands for: where something was started last. */
export const playingOn = (l: RemoteDevice[]): (Target & { nowPlaying: RemotePlaying }) | null =>
  reachable(l)
    .filter((d): d is Target & { nowPlaying: RemotePlaying } => !!d.nowPlaying && (d.nowPlaying.kind === undefined || d.nowPlaying.kind === 'movie' || d.nowPlaying.kind === 'episode' || d.nowPlaying.kind === 'video'))
    .sort((a, b) => b.nowPlaying.startedAt - a.nowPlaying.startedAt)[0] ?? null;

/** The place now: what the device said, moved on by the clock while it plays. */
export function placeNow(p: Pick<RemotePlaying, 'positionMs' | 'paused' | 'runtimeMs'>, saidAt: number, now: number): number {
  const at = p.paused ? p.positionMs : p.positionMs + Math.max(0, now - saidAt);
  return Math.max(0, p.runtimeMs ? Math.min(at, p.runtimeMs) : at);
}

/** Waiting time before the next try to connect: 1, 2, 4 … 30 s. */
export const retryMs = (tries: number): number => Math.min(30_000, 1000 * 2 ** Math.min(tries, 5));

export function deviceSign(d: Pick<RemoteDevice, 'deviceName' | 'app'>): SignName {
  const name = `${d.deviceName} ${d.app ?? ''}`;
  if (/\btv\b|fernseher|chromecast|bravia|shield|fire ?stick|kodi/i.test(name)) return 'tv';
  if (/iphone|ipad|phone|handy|pixel|galaxy|tablet|android/i.test(name)) return 'mobile';
  if (/\bmac|macbook|windows|linux|desktop|laptop|\bpc\b|chrome|safari|firefox|edge|browser/i.test(name)) return 'laptop';
  return 'tv';
}
