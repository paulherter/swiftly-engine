// Labels for the extras rail and the version choice (Player DetailView extras rail; MediaVersions.swift:60-66 version labels).
import type { ExtraKind, MediaFile } from './api/types';
import { size } from './format';
import { t, lang } from './i18n';
import { channelWord, codecLabel, trackName } from './player/logic';

/** The German kind label under an extra's title; a kind the web does not know reads "Extra". */
export function extraKindLabel(kind: ExtraKind | string): string {
  switch (kind) {
    case 'trailer':
      return t('Trailer');
    case 'behind_the_scenes':
      return t('Hinter den Kulissen');
    case 'deleted_scene':
      return t('Entfallene Szene');
    case 'featurette':
      return t('Featurette');
    case 'interview':
      return t('Interview');
    case 'scene':
      return t('Szene');
    case 'short':
      return t('Kurzfilm');
    case 'clip':
      return t('Clip');
    default:
      return t('Extra');
  }
}

/** The file name without folder and extension; the engine sends the file name as the version's name. */
export function versionName(f: MediaFile, index: number): string {
  const base = f.name.trim().split(/[\\/]/).pop() ?? '';
  const bare = base.replace(/\.[A-Za-z0-9]{1,5}$/, '').trim();
  return bare || t('Fassung {n}', { n: index + 1 });
}

/** "4K", "1080p": by the width first, a film in wide format has fewer lines. */
export function pictureWord(w = 0, h = 0): string {
  if (w >= 3200 || h >= 2000) return '4K';
  if (w >= 2400 || h >= 1400) return '1440p';
  if (w >= 1800 || h >= 1000) return '1080p';
  if (w >= 1200 || h >= 700) return '720p';
  return h > 0 ? `${h}p` : '';
}
const HDR: Record<string, string> = { hdr10: 'HDR10', hdr10plus: 'HDR10+', 'hdr10+': 'HDR10+', hlg: 'HLG', dolby_vision: 'Dolby Vision', dv: 'Dolby Vision' };
const hdrWord = (x?: string): string => (!x || /^sdr$/i.test(x) ? '' : (HDR[x.toLowerCase()] ?? x));

/** What a version is called in the choice: the server's word, else what its picture is, else the file's name. */
export function versionLabel(f: MediaFile, index: number): string {
  if (f.versionLabel) return f.versionLabel;
  const v = f.streams?.find((s) => s.kind === 'video');
  return [pictureWord(v?.width, v?.height), hdrWord(v?.hdrType) && 'HDR'].filter(Boolean).join(' · ') || versionName(f, index);
}

/** The file of another episode that is the same version as `f` was; none when nothing says so. */
export function sameVersion(f: MediaFile, files: MediaFile[]): MediaFile | undefined {
  const want = versionLabel(f, 0);
  return files.length > 1 ? files.find((x, i) => versionLabel(x, i) === want) : undefined;
}

/** The rows under "Datei"; a row the server knows nothing about is left out. */
export function fileRows(f: MediaFile): [string, string][] {
  const of = (kind: string) => (f.streams ?? []).filter((s) => s.kind === kind);
  const each = (l: string[]) => [...new Set(l.filter(Boolean))].join(', ');
  const v = of('video')[0];
  const rows: [string, string][] = [
    [t('Container'), [f.container?.toUpperCase(), f.size > 0 ? size(f.size) : ''].filter(Boolean).join(' · ')],
    [t('Video'), v ? [pictureWord(v.width, v.height), v.codec && codecLabel(v.codec), hdrWord(v.hdrType)].filter(Boolean).join(' · ') : f.videoCodec ? codecLabel(f.videoCodec) : ''],
    [t('Ton'), each(of('audio').map((s) => [s.codec && codecLabel(s.codec), channelWord(s.channels)].filter(Boolean).join(' · ')))],
    [t('Untertitel'), each(of('subtitle').map((s, i) => trackName({ ...s, title: s.language ? undefined : s.title }, i + 1, lang)))]
  ];
  return rows.filter(([, x]) => x);
}

/** What tells two versions apart at a glance: "HEVC · MKV · 18,6 GB". */
export function versionDetail(f: MediaFile): string {
  return [f.videoCodec ? f.videoCodec.toUpperCase() : '', f.container ? f.container.toUpperCase() : '', f.size > 0 ? size(f.size) : ''].filter(Boolean).join(' · ');
}
