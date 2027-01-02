// TODO(engine-field): every rule here is a Player rule without a Rust port that the web can use yet. The engine should send
// the results (infoLine, ageText, overviewHead) and the web should only render them.
import type { Item, Person } from './api/types';
import { duration } from './format';
import { t, lang } from './i18n';

/** "12", "12+" and "FSK 12" read "ab 12"; other systems ("PG-13") stay (Player Sources/Shared/ProofRow.swift:81). */
export function ageText(raw: string | undefined): string {
  if (!raw) return '';
  const bare = raw.replace('FSK ', '').replace('+', '');
  return bare && /^\d+$/.test(bare) ? t('ab {age}', { age: bare }) : raw;
}

/** The rating as the Player writes it: one decimal, comma in German (DetailView.swift:588, field `ratingText`). */
/** Somebody's own: whole numbers stay whole, a half one may have come from the old server. */
export const ownRating = (r: number): string => (Number.isInteger(r) ? `${r}` : ratingText(r));
export const ratingText = (r: number): string => r.toFixed(1).replace('.', lang === 'de' ? ',' : '.');

/**
 * The line under the title (DetailView.swift:560-567 `detailsRow`, Inter 14 regular in fontQuiet):
 * year · runtime or season · genres (two). The line shows "Staffel 12" (the season the button continues with)
 * where the Player code prints the count ("N Staffeln"), so `season` wins when it is known.
 * TODO(engine-field): `genres: string[]` on the item and `currentSeason: number` on a series.
 */
export function infoLine(item: Item, o: { seasons: number; season?: number }): string {
  const parts: (string | number | undefined)[] = [item.year];
  if (item.kind === 'series') {
    if (o.season && o.season > 0) parts.push(t('Staffel {n}', { n: o.season }));
    else if (o.seasons > 0) parts.push(t(o.seasons === 1 ? '{n} Staffel' : '{n} Staffeln', { n: o.seasons }));
  } else parts.push(duration(item.runtimeMs));
  if (item.genres?.length) parts.push(item.genres.slice(0, 2).join(', '));
  return parts.filter(Boolean).join(' · ');
}

/** The description cut for the collapsed view: 150 characters at a word end, "Mehr" follows (DetailView.swift:521-546). */
export function overviewHead(text: string, cut = 150): { head: string; long: boolean } {
  const long = text.length > cut + 20;
  if (!long) return { head: text, long };
  const head = text.slice(0, cut);
  const sp = head.lastIndexOf(' ');
  return { head: (sp >= 0 ? head.slice(0, sp) : head) + '… ', long };
}

/** A picture width that is sharp on this screen: the share of the window it covers, times the pixel ratio, up to the next step (Player asks 1600 for a 62 % backdrop). */
export function sharpWidth(share: number, win = typeof window === 'undefined' ? 1440 : window.innerWidth, dpr = typeof window === 'undefined' ? 1 : window.devicePixelRatio): number {
  const need = Math.max(win * share, 520) * Math.max(1, dpr);
  return [1280, 1920, 2560, 3840].find((w) => w >= need) ?? 3840;
}

/** A list without repeated ids: the server may send one title twice (two collections, similar + extras), a keyed list must not. */
export function uniqueById<T extends { id: string }>(list: readonly T[]): T[] {
  const seen = new Set<string>();
  return list.filter((x) => !seen.has(x.id) && !!seen.add(x.id));
}

export type CastEntry = Person & { key: string };

/**
 * The cast rail: directors first, then up to 12 actors, at most 14 in all. One person in two roles (director and actor,
 * or two characters) stays two entries with their own key; an identical entry (same person, kind and role) is dropped.
 */
export function castRail(people: readonly Person[]): CastEntry[] {
  const seen = new Set<string>();
  const entry = (p: Person): CastEntry => ({ ...p, key: `${p.id}|${p.kind.toLowerCase()}|${p.role ?? ''}` });
  const fresh = (p: CastEntry) => !seen.has(p.key) && !!seen.add(p.key);
  const kind = (k: string) => people.filter((x) => x.kind.toLowerCase() === k).map(entry);
  const directors = kind('director').filter(fresh);
  const actors = kind('actor').filter(fresh).slice(0, 12);
  return [...directors, ...actors].slice(0, 14);
}

/** The header picture of a title: the backdrop, else the poster, else none. Only a picture the item has is ever requested. */
export function heroPicture(images: Item['images']): 'backdrop' | 'primary' | null {
  return images?.backdrop ? 'backdrop' : images?.primary ? 'primary' : null;
}
