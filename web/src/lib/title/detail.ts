// What the page of a film or a series fetches: for the router, which asks before it opens the page, and for the page itself.
import { resolve } from '$app/paths';
import { v1 } from '../api/client';
import { ApiError, writes } from '../api/core';
import { everyPage } from '../api/every-page';
import { seriesOfSeason } from '../api/series';
import { imageUrl, metItem, type Marked } from '../api/items';
import { heroPicture, sharpWidth } from '../detail-rules';
import type { Extra, Item, Person } from '../api/types';
import { seriesTarget, type SeriesTarget } from '../player/logic';
import { isShelfItem } from '../state/shelves';
import type { Source } from '../state/visit.svelte';

/** `episodes`: every episode of the series when the one request got them all (else empty: a season is fetched on its own).
 *  `to`: this address has no page of its own, that one has. */
export type Detail = { item: Item; seasons: Item[]; target: SeriesTarget | null; episodes: Item[]; to?: string };

type Rows = { people: Person[]; extras: Extra[]; similar: Item[]; sets: { id: string; title: string; items: Item[] }[] };
const rows = new Map<string, { n: number; got: unknown }>();
/** As many rows as belong to the titles somebody goes back and forth between; the oldest go first. */
const MOST_ROWS = 160;
/** What stood below the head when this title was open last. Nothing once something was changed or played since: that would be known to be old. */
export function knownBelow<K extends keyof Rows>(row: K, id: string): Rows[K] | undefined {
  const k = rows.get(`${row}:${id}`);
  return k?.n === writes.n ? (k.got as Rows[K]) : undefined;
}
/** Asks for a row and keeps the answer for the next visit, unless something was changed on the way. */
export async function askBelow<K extends keyof Rows>(row: K, id: string, ask: () => Promise<Rows[K]>): Promise<Rows[K]> {
  const n = writes.n;
  const keep = (got: Rows[K]) => {
    const key = `${row}:${id}`;
    rows.delete(key);
    if (n === writes.n) rows.set(key, { n, got });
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

/** The seasons and every episode of a series. */
const inside = (i: string) => Promise.all([v1.items({ parentId: i, kind: 'season', limit: 200 }), everyPage((cursor) => v1.items({ parentId: i, kind: 'episode', recursive: true, limit: 500, cursor }))]);

export const itemPage: Source<Detail> = {
  name: 'item',
  async get(i) {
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
    const [p, all] = await (early ?? inside(i));
    return { item, seasons: p.items, target: seriesTarget(all), episodes: all };
  }
};
