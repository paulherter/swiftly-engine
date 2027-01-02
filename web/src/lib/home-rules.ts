// TODO(engine-field): everything in this file is a Player rule that has no Rust port yet. The engine should send the
// results (seriesId, seriesTitle, rowText, resumeLabel, directPlay) and the web should only render them.
// Sources in the Player: JellyfinKit TitleDetails.swift:154 (continueWatchingRow), Models.swift:251 (episodeCode),
// Sources/Shared/HomeView.swift `Rail` (images, click targets), Shared/DetailCore.swift:206 (resume label), TitleDetails.swift:25 (timeText).
import type { Item, MediaFile } from './api/types';
import { duration } from './format';
import { resumeMs } from './player/logic';
import { t } from './i18n';

/** The series an episode belongs to (the engine sends only the season id today). */
export type SeriesRef = { id: string; title: string; rev: number; /** its own pictures by kind, as the API lists them */ images?: Item['images'] };

/** "S2 · F5" (Player: episodeCode). */
export const episodeCode = (i: Item): string => (i.kind === 'episode' && i.seasonNumber !== undefined && i.episodeNumber !== undefined ? t('S{s} · F{e}', { s: i.seasonNumber, e: i.episodeNumber }) : '');

/** Second line of a Weiterschauen tile: "S2 · F5 · Noch 12 Min." / "1927 · Noch 12 Min." (Player: continueWatchingRow). */
export function continueRow(i: Item): string {
  const run = i.runtimeMs ?? 0;
  const pos = i.userData?.positionMs ?? 0;
  const rest = run > 0 && pos > 0 ? t('Noch {time}', { time: duration(run - pos) }) : '';
  if (!rest) return episodeCode(i) || (i.year ? String(i.year) : '');
  const lead = i.kind === 'episode' ? episodeCode(i) : i.kind === 'movie' && i.year ? String(i.year) : '';
  return lead ? `${lead} · ${rest}` : rest;
}

/** "10:23" or "1:02:03" (resume point on the button). */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

/** The main button: „Fortsetzen ab 10:23“ with progress, else „Abspielen“. */
export const resumeLabel = (playable: Item | null | undefined): string => {
  const at = playable ? resumeMs(playable) : 0;
  return at > 0 ? t('Fortsetzen ab {time}', { time: clock(at) }) : t('Abspielen');
};

/** Click targets. A tile never leads to an episode page: Weiterschauen plays, everything else opens the series. */
export type Hrefs = { play: (id: string) => string; item: (id: string) => string };
export function tileHref(i: Item, h: Hrefs, series?: SeriesRef, from: 'continue' | 'next' | 'other' = 'other'): string {
  if (from === 'continue' && i.files.length > 0) return h.play(i.id);
  if (i.kind === 'episode') return series ? `${h.item(series.id)}?ep=${i.id}` : h.play(i.id);
  return h.item(i.id);
}

/** Direct Play: can this browser play the file as it is? Needs the codecs the engine does not send yet (see MediaFile). */
export interface DirectSupport {
  video: (codec: string) => boolean;
  audio: (codec: string) => boolean;
  container: (name: string) => boolean;
}
export function canDirectPlay(f: Pick<MediaFile, 'container' | 'videoCodec' | 'audioCodec'> | undefined, s: DirectSupport): boolean {
  if (!f?.container || !f.videoCodec) return false;
  return s.container(f.container.toLowerCase()) && s.video(f.videoCodec.toLowerCase()) && (!f.audioCodec || s.audio(f.audioCodec.toLowerCase()));
}

/**
 * True when the file's video codec is known and this browser cannot decode it. A remux cannot fix that (only a conversion
 * could, and the web does not know whether the server converts), so the detail page then points to Swiftly Player, while
 * Play stays. An unknown codec, or only the container or audio in the way, is never a reason for the hint.
 */
export function videoNeedsPlayer(f: Pick<MediaFile, 'videoCodec'> | undefined, s: Pick<DirectSupport, 'video'>): boolean {
  return !!f?.videoCodec && !s.video(f.videoCodec.toLowerCase());
}

const MIME = {
  video: { h264: 'avc1.640028', avc: 'avc1.640028', hevc: 'hvc1.1.6.L153.B0', h265: 'hvc1.1.6.L153.B0', vp9: 'vp09.00.10.08', av1: 'av01.0.08M.08' } as Record<string, string>,
  audio: { aac: 'mp4a.40.2', mp3: 'mp3', ac3: 'ac-3', eac3: 'ec-3', opus: 'opus', flac: 'flac' } as Record<string, string>
};
/** This browser's answers, from canPlayType (what a plain <video> src plays; no transcoding involved). */
export function browserSupport(el: Pick<HTMLVideoElement, 'canPlayType'> = document.createElement('video')): DirectSupport {
  const ok = (s: string) => el.canPlayType(s) !== '';
  const boxOf = (c: string) => (c === 'webm' || c === 'mkv' || c === 'matroska' ? (c === 'webm' ? 'video/webm' : 'video/x-matroska') : 'video/mp4');
  return {
    container: (c) => ok(boxOf(c)),
    video: (c) => (MIME.video[c] ? ok(`video/mp4; codecs="${MIME.video[c]}"`) || ok(`video/webm; codecs="${MIME.video[c]}"`) : false),
    audio: (c) => (MIME.audio[c] ? ok(`video/mp4; codecs="${MIME.audio[c]}"`) || ok(`audio/webm; codecs="${MIME.audio[c]}"`) : false)
  };
}

/** Whether the API lists a picture of this kind for the item: only then the page asks for it (no picture = placeholder, no request). */
export const hasPicture = (images: Item['images'], kind: string): boolean => !!images?.[kind];

/** The picture of a tile: the one of its shape, else the other one, which then stands whole in the middle (`whole`) and is never cut to the shape. */
export function tilePicture(images: Item['images'], shape: 'poster' | 'land'): { kind: 'primary' | 'backdrop'; whole: boolean } {
  const [own, other] = shape === 'land' ? (['backdrop', 'primary'] as const) : (['primary', 'backdrop'] as const);
  return !hasPicture(images, own) && hasPicture(images, other) ? { kind: other, whole: true } : { kind: own, whole: false };
}
