// The person's own order of the home rows. The server stores `{id, hidden}` in show order (crates/engine-core accounts.rs);
// the page knows which rows exist today. Rules here are pure so the home and the editor agree.

/** A row the home can show now. */
export interface Section { id: string; label: string }
export interface SavedRow { id: string; hidden: boolean }
export interface Row extends Section { hidden: boolean }

export const CONTINUE = 'continue';
export const NEXT_UP = 'nextUp';
/** "Weil du … gesehen hast" */
export const BECAUSE = 'because';
/** The rows of requests, by the names the Player gives them. */
export const ARRIVED = 'seerr:arrival';
export const MINE = 'seerr:requests';
export const latestId = (libraryId: string) => `latest:${libraryId}`;

type Latest = { name: string; items: { kind: string }[] };
export const latestKind = (r: Latest) => (['movie', 'series'] as const).find((k) => r.items.length > 0 && r.items.every((i) => i.kind === k));
/** What a "recently added" row is called: by its kind, and by its library where the kind does not tell the rows apart. `title` is a text to translate. */
export function latestName(r: Latest, all: Latest[]): { title: string; name: string } {
  const kind = latestKind(r);
  const alone = !!kind && all.filter((x) => latestKind(x) === kind).length === 1;
  if (!alone && all.length > 1) return { title: 'Zuletzt in {name}', name: r.name };
  return { title: kind === 'movie' ? 'Zuletzt hinzugefügte Filme' : kind === 'series' ? 'Zuletzt hinzugefügte Serien' : 'Zuletzt hinzugefügt', name: r.name };
}

/**
 * Saved order first (rows that no longer exist are skipped), then every row the person never placed, in the default order.
 * A new library therefore appears at the end instead of vanishing.
 */
export function arrange(available: Section[], saved: SavedRow[]): Row[] {
  const by = new Map(available.map((s) => [s.id, s]));
  const out: Row[] = [];
  const seen = new Set<string>();
  for (const r of saved) {
    const s = by.get(r.id);
    if (s && !seen.has(r.id)) {
      out.push({ ...s, hidden: r.hidden });
      seen.add(r.id);
    }
  }
  for (const s of available) if (!seen.has(s.id)) out.push({ ...s, hidden: false });
  return out;
}

/**
 * The rows of requests have their own default place, also for a person who sorted the others before there were any: the
 * arrivals on top, "Meine Anfragen" right behind what is being watched. Once placed they stay where the person put them.
 */
export function arrangeHome(available: Section[], saved: SavedRow[]): Row[] {
  const rows = arrange(available, saved);
  const loose = (id: string) => {
    const at = rows.findIndex((r) => r.id === id);
    return at < 0 || saved.some((r) => r.id === id) ? [] : rows.splice(at, 1);
  };
  const [arrived, mine] = [loose(ARRIVED), loose(MINE)];
  rows.splice(Math.max(...[CONTINUE, NEXT_UP].map((id) => rows.findIndex((r) => r.id === id))) + 1, 0, ...mine);
  rows.unshift(...arrived);
  return rows;
}

/** What to send: the arranged rows, plus saved ids this page does not know (a newer app's rows) so they survive. */
export function toSave(rows: Row[], saved: SavedRow[]): SavedRow[] {
  const known = new Set(rows.map((r) => r.id));
  return [...rows.map((r) => ({ id: r.id, hidden: r.hidden })), ...saved.filter((r) => !known.has(r.id))];
}

/** Moves one row; out-of-range targets are clamped. Returns the same list when nothing changes. */
export function move<T>(list: T[], from: number, to: number): T[] {
  const end = Math.max(0, Math.min(list.length - 1, to));
  if (from < 0 || from >= list.length || from === end) return list;
  const next = list.slice();
  const [it] = next.splice(from, 1);
  next.splice(end, 0, it);
  return next;
}

export const setHidden = (rows: Row[], id: string, hidden: boolean): Row[] => rows.map((r) => (r.id === id ? { ...r, hidden } : r));

/** Where a dragged row lands: its start slot plus the pointer's travel in whole row heights. */
export const dropIndex = (from: number, dy: number, rowHeight: number, count: number): number => Math.max(0, Math.min(count - 1, from + Math.round(dy / Math.max(1, rowHeight))));

/** True when the person's list differs from the default (the "Zurücksetzen" button shows only then). */
export const isCustom = (rows: Row[], available: Section[]): boolean => rows.some((r) => r.hidden) || rows.some((r, i) => r.id !== available[i]?.id);
