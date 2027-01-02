// Deleting a title with its files: what stands in the window and on its button. The server decides what can go (docs/API.md).
import type { Coded, DeleteAnswer, DeleteFile, DeletePart, DeletePreview, DeleteStays } from '../api/types';
import { ApiError } from '../api/core';
import { errorText, said } from '../api/error-text';
import { count, sharedSize } from '../format';
import { t } from '../i18n';
import { DELETE_CODES } from '../i18n/delete';
import { episodesText, seasonName } from '../requests';

/** How much some parts are, in words. Every number of one window comes from one scale, so what is seen adds up. */
export type Scale = (l: { bytes: number }[]) => string;
export const scaleOf = (d: DeletePreview): Scale => sharedSize(d.parts.map((p) => p.bytes));

type Named = Pick<DeletePart, 'id' | 'season' | 'quality'> & { service?: string | null };

export const filesText = (n: number): string => (n === 1 ? t('1 Datei') : t('{n} Dateien', { n: count(n) }));
const join = (l: (string | false | null | undefined)[]): string => l.filter(Boolean).join(' · ');

/** The sentence of a code, with its names filled in. A code this version does not know, or one without its names: what the server wrote. */
export function sentence({ code, values }: Coded, own: string | null): string {
  // A file is only missing: there is no name to say.
  if (code === 'list_changed' && !values?.file) return t('Im Ordner liegt jetzt etwas anderes als in der Liste.');
  const text = DELETE_CODES[code ?? '']?.[0];
  const names: Record<string, string> = {};
  for (const [k, v] of Object.entries(values ?? {})) if (v !== null && v !== undefined) names[k] = Array.isArray(v) ? seasonList(v as number[]) : typeof v === 'number' ? count(v) : String(v);
  if (!text || [...text.matchAll(/\{(\w+)\}/g)].some(([, k]) => !names[k])) return own ? said(own) : '';
  return t(text, names);
}
/** A file whose place is unclear: where the service has it and where the library does, once the server says so. */
export function foldersOf({ code, values }: Coded): string[] {
  const path = (k: string) => (typeof values?.[k] === 'string' ? (values[k] as string) : '');
  if (code !== 'file_place_unclear' || !path('there') || !path('here')) return [];
  return [t('In {service}: {path}', { service: String(values?.service ?? ''), path: path('there') }), t('In der Mediathek: {path}', { path: path('here') })];
}
/** "Staffel 2 und Staffel 3" */
function seasonList(l: number[]): string {
  const names = l.map(seasonName);
  const last = names.pop() ?? '';
  return names.length ? t('{a} und {b}', { a: names.join(', '), b: last }) : last;
}
/** Why a call was refused. Nothing went then, and that is said; not while somebody else's delete runs, there something does go. */
export function refusal(e: unknown): string {
  if (!(e instanceof ApiError) || !DELETE_CODES[e.code]) return errorText(e);
  const why = sentence(e, e.message);
  // The sentence of the other one says it already.
  return ['delete_running', 'file_place_unclear'].includes(e.code) ? why : `${why} ${t('Es wurde nichts gelöscht.')}`;
}

/** "Staffel 2", "Staffel 2 · 4K", "4K-Fassung"; two services with the same thing are told apart by their name. */
export function partName(p: Named, all: Named[]): string {
  const beside = all.filter((x) => x.id !== p.id && x.season === p.season);
  const film = p.season === null;
  if (!film && !beside.length) return seasonName(p.season ?? 0);
  return join([!film && seasonName(p.season ?? 0), versionName(p, all)]);
}
/** One version beside the others of the same film or season: "4K", "Normal". */
export function versionName(p: Named, all: Named[]): string {
  const film = p.season === null;
  const twin = all.some((x) => x.id !== p.id && x.season === p.season && x.quality === p.quality);
  return join([p.quality === '4k' ? (film ? t('4K-Fassung') : '4K') : film ? t('Normale Fassung') : t('Normal'), twin && p.service]);
}
/** The parts of a show by season, as they stand in the window. */
export function bySeason(parts: DeletePart[]): { season: number; parts: DeletePart[] }[] {
  const seasons = [...new Set(parts.map((p) => p.season ?? 0))].sort((a, b) => (a || Infinity) - (b || Infinity));
  return seasons.map((season) => ({ season, parts: parts.filter((p) => (p.season ?? 0) === season) }));
}
/** A press on a season: everything of it that can go, or nothing of it. */
export function flipSeason(parts: DeletePart[], picked: string[]): string[] {
  const ids = parts.filter((p) => p.possible).map((p) => p.id);
  return ids.some((id) => picked.includes(id)) ? picked.filter((id) => !ids.includes(id)) : [...picked, ...ids];
}
/** Whether a season is ticked: all of it that can go, some of it, or nothing. */
export function tickOf(parts: DeletePart[], picked: string[]): boolean | 'mixed' {
  const can = parts.filter((p) => p.possible);
  const n = can.filter((p) => picked.includes(p.id)).length;
  return n > 0 && (n === can.length || 'mixed');
}

/** The line under a season or a version: how much it is, a download that ends with it. The versions of one season are one line. */
export function partFacts(l: DeletePart[], amount: Scale): string {
  const sum = (of: (p: DeletePart) => number) => l.reduce((n, p) => n + of(p), 0);
  const [files, downloads] = [sum((p) => p.files), sum((p) => p.downloads.length)];
  const episodes = episodesOf(l);
  const seeker = l.find((p) => p.searching && p.service);
  const ticked = l.find((p) => p.watched && p.service);
  return join([
    episodes > 0 ? episodesText(episodes) : files > 0 && filesText(files),
    amount(l),
    l.length === 1 && l[0].quality === 'hd' && l[0].picture === '4k' && t('Bild in 4K'),
    downloads > 0 && (downloads === 1 ? t('1 Download wird abgebrochen') : t('{n} Downloads werden abgebrochen', { n: downloads })),
    !files && !downloads && (sum((p) => p.requests) > 0 ? t('Nur angefragt') : seeker ? t('Noch nichts da, {service} sucht danach', { service: seeker.service ?? '' }) : !!ticked && t('In {service} noch angehakt', { service: ticked.service ?? '' }))
  ]);
}
/** An episode counts once, although it is there in two versions. */
const episodesOf = (l: DeletePart[]): number => [...new Set(l.map((p) => p.season))].reduce<number>((n, s) => n + Math.max(...l.filter((p) => p.season === s).map((p) => p.episodes)), 0);
/** Under "Alle": how much everything is that can go. */
export const allFacts = (l: DeletePart[], amount: Scale): string => join([episodesOf(l) > 0 && episodesText(episodesOf(l)), amount(l)]);
/** "Normal + 4K": what a season can be opened for. */
export const versionsText = (l: DeletePart[]): string => (new Set(l.map((p) => p.quality)).size === l.length ? l.map((p) => (p.quality === '4k' ? '4K' : t('Normal'))).join(' + ') : t('{n} Fassungen', { n: l.length }));

/** `more` stands for that many files without their names. */
const hidden = (s: DeleteStays): number => Number(s.values?.files ?? 0);

type Staying = Pick<DeletePart, 'stays' | 'quality' | 'service'>;
/**
 * The files that stay, each once, although two seasons may name the same one; the ones without names in one line. A double episode
 * belongs to one version: the 4K file of the same name is another one.
 */
function eachOnce(parts: Staying[]): Map<string, DeleteStays> {
  const out = new Map<string, DeleteStays>();
  for (const p of parts)
    for (const s of p.stays) {
      const key = s.code === 'other_season' ? JSON.stringify([p.quality, p.service, s.name]) : s.name === '…' ? `… ${s.code}` : s.name;
      const old = s.code === 'more' ? out.get(key) : undefined;
      out.set(key, old ? { ...s, values: { files: hidden(old) + hidden(s) } } : s);
    }
  return out;
}
export const staysOf = (parts: Staying[]): DeleteStays[] => [...eachOnce(parts).values()];
/** Of the files with several seasons in them: those that go after all, because every season in them is ticked. They stand in the list then. */
const going = (chosen: DeletePart[]): Map<string, DeleteStays> =>
  eachOnce(chosen.map((p) => ({ ...p, stays: p.stays.filter((s) => s.code === 'other_season' && Array.isArray(s.values?.seasons) && (s.values.seasons as number[]).every((n) => chosen.some((c) => c.season === n && c.quality === p.quality && c.service === p.service))) })));
/** What stays of some of the ticked parts, without the double episodes that go along. */
export function staying(chosen: DeletePart[], some = chosen): DeleteStays[] {
  const along = going(chosen);
  return [...eachOnce(some)].filter(([key]) => !along.has(key)).map(([, s]) => s);
}
/** What the answer names as still there and a person has to know: a file with an episode of a season that was not ticked counts once. */
export function leftOver(d: DeletePreview, a: DeleteAnswer): DeleteStays[] {
  const same = (x: DeleteStays, y: DeleteStays) => x.code === y.code && x.name === y.name;
  const doubles = a.stays.filter((s) => s.code === 'other_season');
  const known = staying(d.parts.filter((p) => a.parts.some((x) => x.id === p.id))).filter((s) => doubles.some((x) => same(x, s)));
  const fresh = doubles.filter((s, n) => !known.some((x) => same(x, s)) && doubles.findIndex((x) => same(x, s)) === n);
  return [...known, ...fresh, ...a.stays.filter((s) => s.code === 'unread')];
}

/** How many files that is, the ones without names counted. */
export const howMany = (l: DeleteStays[]): number => l.reduce((n, s) => n + (s.code === 'more' ? hidden(s) : 1), 0);
export const stayText = (l: DeleteStays[]): string => (howMany(l) === 1 ? t('1 Datei bleibt') : t('{n} Dateien bleiben', { n: count(howMany(l)) }));

/** Said right at a ticked season: a double episode stays, because the other season in it is not ticked. '' when there is none. */
export function sharedText(season: DeletePart[], chosen: DeletePart[]): string {
  const l = staying(chosen, season.filter((p) => chosen.includes(p))).filter((s) => s.code === 'other_season');
  const others = [...new Set(l.flatMap((s) => (Array.isArray(s.values?.seasons) ? (s.values.seasons as number[]) : [])))].sort((a, b) => a - b);
  if (!l.length || !others.length) return '';
  return l.length === 1 ? t('1 Datei bleibt, darin steckt auch {seasons}.', { seasons: seasonList(others) }) : t('{n} Dateien bleiben, darin steckt auch {seasons}.', { n: count(l.length), seasons: seasonList(others) });
}

/** The code of a preview without lists; only this page says it. */
export const NO_LIST = 'no_list';
/**
 * The preview as this window may use it. An engine from before the lists can not say what goes with a part, so nothing can be ticked.
 * Another film file is never confirmed with a tick: a part that asks for one stays shut. What the server marks as an extra or a trailer is none.
 */
export function usable(d: DeletePreview): DeletePreview {
  if (d.parts.some((p) => p.possible && !Array.isArray(p.list))) return { ...d, possible: false, why: 'Dieser Server zeigt noch nicht, welche Dateien mitgehen. Aktualisier ihn erst.', code: NO_LIST, values: null, parts: [] };
  const parts = d.parts.map((p) => {
    const film = p.possible && p.list?.find((f) => f.kind === 'video' && f.needsTick && !f.onlyWith && !f.extra && !f.trailer);
    return film ? { ...p, possible: false, why: null, code: 'file_beside_unsafe', values: { file: film.path, service: p.service ?? 'Swiftly Engine' } } : p;
  });
  return { ...d, parts };
}
/**
 * Everything that goes with the chosen parts, each once. What one of them surely owns needs no tick, whatever another one says. A file
 * over several parts goes only with all of them.
 */
export function filesOf(chosen: DeletePart[]): DeleteFile[] {
  const out = new Map<string, DeleteFile>();
  for (const f of chosen.flatMap((p) => p.list ?? [])) {
    if (f.onlyWith && !f.onlyWith.every((id) => chosen.some((p) => p.id === id))) continue;
    const old = out.get(f.id);
    if (!old || (old.needsTick && !f.needsTick)) out.set(f.id, f);
  }
  return [...out.values()].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
}
/** The entries a person has to tick one by one. */
export const openFiles = (chosen: DeletePart[]): DeleteFile[] => filesOf(chosen).filter((f) => f.needsTick);

const KINDS: Record<string, (n: number) => string> = {
  video: (n) => (n === 1 ? t('1 Video') : t('{n} Videos', { n: count(n) })),
  subtitle: (n) => (n === 1 ? t('1 Untertitel') : t('{n} Untertitel', { n: count(n) })),
  picture: (n) => (n === 1 ? t('1 Bild') : t('{n} Bilder', { n: count(n) })),
  folder: () => t('Vorschaubilder'),
  nfo: (n) => (n === 1 ? t('1 NFO-Datei') : t('{n} NFO-Dateien', { n: count(n) })),
  season_info: (n) => (n === 1 ? t('1 Staffel-Info') : t('{n} Staffel-Infos', { n: count(n) })),
  other: (n) => (n === 1 ? t('1 andere Datei') : t('{n} andere Dateien', { n: count(n) }))
};
/** What the videos of the chosen parts are called: the same words and numbers as in the rows above. */
export function videosText(videos: number, chosen: DeletePart[], film: boolean): string {
  if (film) return videos === 1 ? t('Film') : chosen.length > 1 && videos === chosen.length ? t('{n} Fassungen', { n: count(videos) }) : KINDS.video!(videos);
  return episodesOf(chosen) > 0 ? episodesText(episodesOf(chosen)) : KINDS.video!(videos);
}
/** "Film, 2 Untertitel, 1 Bild": files in one line, by kind. */
export function kindsText(l: DeleteFile[], chosen: DeletePart[], film: boolean): string {
  const kind = (f: DeleteFile) => (f.kind === 'picture' && f.count === null ? 'folder' : f.kind !== 'folder' && Object.hasOwn(KINDS, f.kind) ? f.kind : 'other');
  const of = (k: string) => l.filter((f) => kind(f) === k).length;
  return Object.keys(KINDS).filter((k) => of(k) > 0).map((k) => (k === 'video' ? videosText(of(k), chosen, film) : KINDS[k]!(of(k)))).join(', ');
}
export const missingText = (n: number): string => (n === 1 ? t('Noch 1 Datei anhaken') : t('Noch {n} Dateien anhaken', { n: count(n) }));

/** What was confirmed and still lies there, and what went without being in the list: both are said whenever there is any. */
export const leftFiles = (a: DeleteAnswer): string[] => (a.left ?? []).map((f) => f.path);
export const unlisted = (a: DeleteAnswer): string[] => (a.gone ?? []).filter((f) => !f.listed).map((f) => f.path);
export const leftText = (n: number): string => (n === 1 ? t('1 Datei liegt noch da') : t('{n} Dateien liegen noch da', { n: count(n) }));

const possible = (d: DeletePreview): DeletePart[] => d.parts.filter((p) => p.possible);

/** A film: everything. A series: nothing, so a quick tap on the button never takes a whole series along. */
export const firstPicked = (d: DeletePreview): string[] => (d.item.kind === 'movie' ? possible(d).map((p) => p.id) : []);

/** What the window is opened from: an open season, a request in its quality. */
export interface About { season?: number; is4k?: boolean; /** what somebody asked for; empty = all of it */ seasons?: number[] }
/** The quality a request is for; undefined without one, then both are meant. */
export const isFor4k = (r: { is4k?: boolean } | null | undefined): boolean | undefined => (r ? r.is4k === true : undefined);
/** Only that, and only where it has files. One that is only asked for is never ticked by itself, its request may stay. */
export const aboutPicked = (d: DeletePreview, { season, is4k, seasons }: About): string[] =>
  seasons
    ? possible(d).filter((p) => p.files > 0 && (!seasons.length || (p.season !== null && seasons.includes(p.season)))).map((p) => p.id)
  : season === undefined && (is4k === undefined || d.item.kind !== 'movie')
    ? firstPicked(d)
    : possible(d).filter((p) => p.files > 0 && (season === undefined || p.season === season) && (is4k === undefined || (p.quality === '4k') === is4k)).map((p) => p.id);

/** What stays ticked when the list was read again after a part failed. */
export const stillPicked = (d: DeletePreview, picked: string[]): string[] => possible(d).filter((p) => picked.includes(p.id)).map((p) => p.id);

/**
 * What stays ticked when the list is another one now: nothing. Only the one version of a film is still chosen, it has no tick to set
 * again, and its question is asked anew with the new list.
 */
export const pickedAfterChange = (before: DeletePreview, now: DeletePreview, picked: string[]): string[] =>
  now.item.kind === 'movie' && now.parts.length === 1 && before.parts.length === 1 ? stillPicked(now, picked) : [];

/** The list the person saw is no longer the one of the server. */
const CHANGED = ['delete_changed', 'list_changed', 'list_unconfirmed'];
export const isChange = (code: string | null): boolean => CHANGED.includes(code ?? '');
/** It broke off because something in the folder is not as it was in the list. */
export const brokeByChange = (a: DeleteAnswer): boolean => isChange(a.code) || a.parts.some((p) => isChange(p.code));

/** Why nothing can go, or '' when something can. The server says the reason of the first part for the whole title: the parts say more. */
export function blocked(d: DeletePreview): string {
  if (d.possible && possible(d).length) return '';
  return whysOf(d.parts).join(' ') || sentence(d, d.why) || t('Dazu gibt es nichts zu löschen.');
}
/** The reasons of some parts, each once, with the folders it names. */
export const whysOf = (l: DeletePart[]): string[] => [...new Set(l.map((p) => [sentence(p, p.why), ...foldersOf(p)].join(' ')).filter(Boolean))];

const seasonsIn = (l: Named[]): number => new Set(l.map((p) => p.season)).size;

/** Several parts in a few words. While a version of one of their seasons stays, it is no "2 Staffeln" but "4K von 2 Staffeln", or so many versions. */
function several(l: Named[], all: Named[]): { of: 'seasons' | '4k' | 'hd' | 'versions'; n: number } {
  const n = seasonsIn(l);
  const left = all.filter((p) => l.some((x) => x.season === p.season) && !l.some((x) => x.id === p.id));
  if (l[0].season !== null && !left.length) return { of: 'seasons', n };
  const quality = l[0].quality;
  if (n > 1 && l.every((p) => p.quality === quality) && left.every((p) => p.quality !== quality)) return { of: quality, n };
  return { of: 'versions', n: l.length };
}

/** Nothing of these is here, loading or asked for, they are only ticked at one service: that is ended, and nothing is deleted. The answer is its name. */
export function onlyTicked(l: DeletePart[]): string {
  const one = l[0]?.service;
  return one && l.every((p) => p.watched && p.service === one && !p.files && !p.downloads.length && !p.requests && !p.stays.length && !p.list?.length) ? one : '';
}

/** The deed on the button, with how much it is: "2 Staffeln löschen · 19 GB". */
export function deleteWord(d: DeletePreview, picked: string[]): string {
  const l = d.parts.filter((p) => picked.includes(p.id));
  if (!l.length) return t('Löschen');
  const service = onlyTicked(l);
  if (service) return t('In {service} abhaken', { service });
  const film = d.item.kind === 'movie';
  let word: string;
  if (film && d.parts.length === 1) return t('Löschen');
  if (!film && d.parts.length > 1 && l.length === d.parts.length) word = t('Ganze Serie löschen');
  else if (l.length === 1) word = t('{name} löschen', { name: partName(l[0], d.parts) });
  else if (film && l.length === 2 && d.parts.length === 2) word = t('Beide Fassungen löschen');
  else {
    const { of, n } = several(l, d.parts);
    if (of === 'seasons') word = n === 1 ? t('{name} löschen', { name: seasonName(l[0].season ?? 0) }) : t('{n} Staffeln löschen', { n });
    else word = of === '4k' ? t('4K von {n} Staffeln löschen', { n }) : of === 'hd' ? t('Normal von {n} Staffeln löschen', { n }) : t('{n} Fassungen löschen', { n });
  }
  return join([word, scaleOf(d)(l)]);
}

/** The last line before the button: requests of anybody that go away with the ticked parts, and that there is no way back. One that goes on for a part that stays does not count. */
export function lastWord(l: DeletePart[], all: DeletePart[]): string {
  if (onlyTicked(l)) return '';
  const left = new Set(all.filter((p) => !l.some((x) => x.id === p.id)).flatMap((p) => p.requestIds));
  const n = new Set(l.flatMap((p) => p.requestIds).filter((id) => !left.has(id))).size;
  return [n > 0 && (n === 1 ? t('1 Anfrage wird mit entfernt.') : t('{n} Anfragen werden mit entfernt.', { n: count(n) })), t('Lässt sich nicht rückgängig machen.')].filter(Boolean).join(' ');
}

/** What is said once everything ticked is gone. */
function goneName(d: DeletePreview, a: DeleteAnswer): string {
  const service = onlyTicked(d.parts.filter((p) => a.parts.some((x) => x.id === p.id)));
  if (service && !a.itemGone) return t('In {service} abgehakt', { service });
  // The page is gone, but another version can still be there, in a library of its own, or a service still looks for it.
  const rest = d.parts.some((p) => !a.parts.some((x) => x.id === p.id));
  if (a.itemGone && !rest) return d.item.kind === 'movie' ? t('Film gelöscht') : t('Serie gelöscht');
  if (a.parts.length === 1) return d.item.kind === 'movie' && d.parts.length === 1 ? t('Film gelöscht') : t('{name} gelöscht', { name: partName(a.parts[0], d.parts) });
  const { of, n } = several(a.parts, d.parts);
  if (of !== 'seasons') return of === '4k' ? t('4K von {n} Staffeln gelöscht', { n }) : of === 'hd' ? t('Normal von {n} Staffeln gelöscht', { n }) : t('{n} Fassungen gelöscht', { n });
  return n === 1 ? t('{name} gelöscht', { name: seasonName(a.parts[0].season ?? 0) }) : t('{n} Staffeln gelöscht', { n });
}
/** What the short note says. An episode of a ticked season in a file that stayed is not gone, so that is said as well. */
export function goneText(d: DeletePreview, a: DeleteAnswer): string {
  const kept = leftOver(d, a).length;
  const [left, extra] = [leftFiles(a).length, unlisted(a).length];
  return [
    goneName(d, a),
    kept > 0 && (kept === 1 ? t('1 Datei bleibt') : t('{n} Dateien bleiben', { n: count(kept) })),
    left > 0 && leftText(left),
    extra > 0 && (extra === 1 ? t('1 Datei ist weg, die nicht in der Liste stand') : t('{n} Dateien sind weg, die nicht in der Liste standen', { n: count(extra) }))
  ].filter(Boolean).join(', ');
}

export type ReportLine = { id: string; name: string; gone: string; left: string };
/** It broke off: for each ticked part what is gone and what is not. */
export function report(d: DeletePreview, a: DeleteAnswer): ReportLine[] {
  // What went can be a part of a file list in whole GB: it has its own decimals.
  const amount = sharedSize(a.parts.map((x) => x.bytes));
  return a.parts.map((x) => {
    const p = d.parts.find((y) => y.id === x.id);
    // Everything of it can be in a file it shares with another season, and that one is still there.
    const shared = x.files > 0 || x.left > 0 ? undefined : p?.stays.find((s) => s.code === 'other_season' && a.stays.some((y) => y.name === s.name));
    const open = x.left > 0 || !!x.why || !!x.code || !!shared;
    return {
      id: x.id,
      name: d.item.kind === 'movie' && d.parts.length === 1 ? t('Film') : partName(p ?? x, d.parts),
      gone: x.files > 0 ? join([t('Weg: {what}', { what: filesText(x.files) }), amount([x])]) : open ? '' : t('Weg'),
      left: [x.left > 0 && t('Nicht weg: {what}.', { what: filesText(x.left) }), sentence(x, x.why), shared && sentence(shared, shared.text)].filter(Boolean).join(' ')
    };
  });
}

/** What is said above it. */
export const brokeOff = (a: DeleteAnswer): string => sentence(a, a.text) || t('Es ist noch nicht alles gelöscht.');
