// What the page of a film or a series fetches: for the router, which asks before it opens the page, and for the page itself.
import { resolve } from '$app/paths';
import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import { everyPage } from '../api/every-page';
import { seriesOfSeason } from '../api/series';
import { imageUrl, metItem, type Marked } from '../api/items';
import { heroPicture, sharpWidth } from '../detail-rules';
import { placeFile } from '../player/logic';
import type { DiscoverCard, Extra, Item, NextEpisode, Person } from '../api/types';
import { reload } from '../state/reload';
import { isShelfItem } from '../state/shelves';
import type { Source } from '../state/visit.svelte';
import { asItem, asksHere, itemOf, libraryPage, NotAllowed, placeOf, readKnown, wayHome, type Known } from './outside';

/** `target`: where the series goes on. `episodes`: those of its season; empty when they are very many, the page then asks for them itself.
 *  `to`: this address has no page of its own, that one has. */
export type SeriesTarget = Required<Pick<NextEpisode, 'episode' | 'mode'>>;
export type Detail = { item: Item; seasons: Item[]; target: SeriesTarget | null; episodes: Item[]; to?: string; /** a title that is not here: what is known of it */ out?: Known; /** nobody asks for anything on this server, or not this person */ none?: 'off' | 'right' };

/** What stood on the page and is no longer there. Of the episodes only those of a season that was asked for again: the others are just not shown. */
export function goneFrom(before: Pick<Detail, 'seasons' | 'episodes'>, now: Pick<Detail, 'seasons' | 'episodes'>): string[] {
  const there = new Set([...now.seasons, ...now.episodes].map((x) => x.id));
  const read = new Set(now.episodes.map((e) => e.parentId));
  const seasons = before.seasons.filter((s) => !there.has(s.id)).map((s) => s.id);
  return [...seasons, ...before.episodes.filter((e) => !there.has(e.id) && (read.has(e.parentId) || seasons.includes(e.parentId ?? ''))).map((e) => e.id)];
}

type Rows = { people: Person[]; extras: Extra[]; similar: Item[]; recommended: DiscoverCard[]; sets: { id: string; title: string; items: Item[] }[] };
type Row = { asked: number; got: unknown };
const rows: Map<string, Row> = new Map(reload.keeps('rows', 8, () => [...rows].map(([key, r]) => [key, { asked: 0, got: r.got }])) as [string, Row][]);
let asks = 0;
/** As many rows as belong to the titles somebody goes back and forth between; the oldest go first. */
const MOST_ROWS = 160;
/** What stood below the head when this title was open last. It stands there until the new answer comes, which is always asked for:
 *  a heart, a tick or a film that was played since is no reason to show empty shapes. */
export const knownBelow = <K extends keyof Rows>(row: K, id: string): Rows[K] | undefined => rows.get(`${row}:${id}`)?.got as Rows[K] | undefined;
/** Asks for a row and keeps the answer for the next visit. */
export async function askBelow<K extends keyof Rows>(row: K, id: string, ask: () => Promise<Rows[K]>): Promise<Rows[K]> {
  const asked = ++asks;
  const keep = (got: Rows[K]) => {
    const key = `${row}:${id}`;
    // Asked before the answer that is kept: it knows less.
    if ((rows.get(key)?.asked ?? 0) > asked) return;
    rows.delete(key);
    rows.set(key, { asked, got });
    if (rows.size > MOST_ROWS) rows.delete(rows.keys().next().value as string);
  };
  try {
    const got = await ask();
    keep(got);
    return got;
  } catch (e) {
    // The server has no such row for this title: the page left it out, and does so again. No answer at all says nothing.
    if (e instanceof ApiError && e.code === 'not_found') keep([] as unknown as Rows[K]);
    throw e;
  }
}
const people = (id: string) => askBelow('people', id, () => v1.people(id));
const extras = (id: string) => askBelow('extras', id, () => v1.extras(id));
const similar = (id: string) => askBelow('similar', id, () => v1.similar(id));
const askFor = { people, extras, similar };

type Below = { people: Promise<Person[]>; extras: Promise<Extra[]>; similar?: Promise<Item[]> };
let opened: { id: string; at: number; get: Partial<Below> } | undefined;
/** Held until the next one, or the browser may drop it on the way. */
let picture: HTMLImageElement | undefined;
/** The large picture of a title page, in the width it is drawn in. */
export const HERO_SHARE = 0.62;
const heroUrl = (p: { id: string; kind: 'backdrop' | 'primary'; of: Marked }) => imageUrl(p.id, p.kind, sharpWidth(HERO_SHARE), p.of);
/** Asked ahead for the page that is about to open, and not for longer. */
const AHEAD_MS = 10_000;
/** Somebody goes to this title: what stands below its head is asked for now, not once the page has opened. */
export function opening(id: string): void {
  if (placeOf(id)) return;
  const known = metItem(id);
  const get: Below = { people: people(id), extras: extras(id), similar: known ? similar(id) : undefined };
  // What failed is not handed out: the page asks anew. That the server has no such row is an answer.
  for (const row of Object.keys(get) as (keyof Below)[]) get[row]?.catch((e) => void (e instanceof ApiError && e.code === 'not_found' ? 0 : delete get[row]));
  opened = { id, at: Date.now(), get };
  const kind = heroPicture(known?.images);
  if (!known || !kind || typeof Image === 'undefined') return;
  picture = new Image();
  picture.fetchPriority = 'high';
  picture.src = heroUrl({ id, kind, of: known });
}
/** The answer for one row of the page: the one on its way, handed out once, or a new one. */
export function below<K extends keyof Below>(row: K, id: string): Promise<Awaited<NonNullable<Below[K]>>> {
  const on = opened?.id === id && Date.now() - opened.at < AHEAD_MS ? opened.get : {};
  const p = on[row] ?? askFor[row](id);
  delete on[row];
  return p as Promise<Awaited<NonNullable<Below[K]>>>;
}

/** The seasons of a series and where it goes on, with the season that is in. The other seasons come when somebody opens them. */
const inside = (i: string) => Promise.all([v1.items({ parentId: i, kind: 'season', limit: 200 }), v1.next(i)]);
/** Every episode of one season, without the specials that air in it. */
export const seasonEpisodes = async (id: string) => (await everyPage((cursor) => v1.items({ parentId: id, kind: 'episode', limit: 500, cursor }))).filter((e) => e.parentId === id);
/** Every episode of a series: only for what needs them all. */
export const allEpisodes = (id: string) => everyPage((cursor) => v1.items({ parentId: id, kind: 'episode', recursive: true, limit: 500, cursor }));

/** What a page is kept under. Of a title that is not here `named` is the request the link is about. */
export const pageKey = (id: string, named = ''): string => (named && placeOf(id) ? `${id}/${named}` : id);
/** A title that is not here, as the page shows one that is. */
export const missingPage = (out: Known): Detail => ({ item: asItem(out), seasons: [], target: null, episodes: [], out });
async function outside(key: string): Promise<Detail | null> {
  const [id, ...rest] = key.split('/');
  const place = placeOf(id);
  if (!place) return null;
  const named = rest.join('/');
  const nobody = (none: 'off' | 'right'): Detail => ({ ...missingPage({ d: { card: { ...place, title: '', inLibrary: false }, seasons: [], seasonsHave: [], inLibrary: false }, rights: null, requests: [], at: 0 }), none });
  if (!(await asksHere())) {
    const itemId = await itemOf(place);
    return itemId ? { ...nobody('off'), none: undefined, to: libraryPage(itemId) } : nobody('off');
  }
  const known = await readKnown(place, named).catch((e) => {
    if (e instanceof NotAllowed) return null;
    throw e;
  });
  if (!known) return nobody('right');
  const to = wayHome(known, named);
  return { ...missingPage(known), ...(to ? { to } : {}) };
}

export const itemPage: Source<Detail> = {
  name: 'item',
  async get(i) {
    const away = await outside(i);
    if (away) return away;
    // Known from the tile that was pressed: its episodes need not wait for the answer that says so.
    const early = metItem(i)?.kind === 'series' ? inside(i) : undefined;
    early?.catch(() => {});
    const item = await v1.item(i);
    const bare = { item, seasons: [], target: null, episodes: [] };
    // Books and photos have no title page here.
    if (isShelfItem(item)) return { ...bare, to: resolve('/') };
    // There is no page for a single episode or season: go to its series, with the episode in view.
    if ((item.kind === 'episode' || item.kind === 'season') && item.parentId) {
      const sid = item.kind === 'season' ? item.parentId : (await seriesOfSeason(item.parentId))?.id;
      if (sid) return { ...bare, to: `${resolve('/item/[id]', { id: sid })}${item.kind === 'episode' ? `?ep=${item.id}` : ''}` };
    }
    if (item.kind !== 'series') return bare;
    const [p, next] = await (early ?? inside(i));
    return { item, seasons: p.items, target: next.episode && next.mode ? { episode: next.episode, mode: next.mode } : null, episodes: next.season ?? [] };
  }
};

/** The film as "Neu zuordnen" takes it: the entry of the chosen version, which may lie in a folder of its own. */
export function matched(item: Item, versionId: string): Item {
  const at = versionId || placeFile(item)?.id;
  const file = item.files.find((f) => f.id === at) ?? item.files[0];
  return file?.itemId ? { ...item, id: file.itemId } : item;
}
