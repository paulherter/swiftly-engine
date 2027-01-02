// The order a playlist had when somebody pressed play: what follows a title goes by it. A list that fills itself ("not seen yet")
// has lost a title by the time it ends, so asking then where it stood finds nothing.
import { v1 } from './api/client';

const PART = 500;

interface Order { list: string; ids: string[]; at: number; /** there is more behind `ids` */ more: boolean; /** the title this page itself goes to next */ next?: string }
let kept: Promise<Order | undefined> | undefined;

/** Reads on until `enough` says so, or to the end. */
async function read(list: string, enough: (ids: string[]) => boolean): Promise<{ ids: string[]; more: boolean }> {
  const ids: string[] = [];
  let cursor: string | undefined;
  do {
    const p = await v1.playlist(list, { limit: PART, ...(cursor ? { cursor } : {}) });
    ids.push(...p.items.map((r) => r.item.id));
    cursor = p.nextCursor ?? undefined;
  } while (cursor && !enough(ids));
  return { ids, more: !!cursor };
}

async function asked(list: string, id: string): Promise<Order | undefined> {
  const { ids, more } = await read(list, (l) => l.includes(id) && l.at(-1) !== id);
  const at = ids.indexOf(id);
  return at < 0 ? undefined : { list, ids, at, more };
}

/** `id` starts out of this list: notes the order, unless it came here by that order. */
export async function startIn(list: string, id: string): Promise<void> {
  const was = await kept?.catch(() => undefined);
  if (was?.list === list && was.next === id) return;
  kept = asked(list, id);
  await kept.catch(() => undefined);
}

/** What follows `id` in this list. `undefined`: it was the last one. */
export async function nextIn(list: string, id: string): Promise<string | undefined> {
  const note = await kept?.catch(() => undefined);
  const o = note?.list === list && note.ids[note.at] === id ? note : await asked(list, id);
  if (!o) return;
  if (o.at + 1 >= o.ids.length && o.more) {
    // The part that was noted is over: on with the first title that was not in it.
    const have = new Set(o.ids);
    const r = await read(list, (l) => l.some((x) => !have.has(x)));
    o.ids.push(...r.ids.filter((x) => !have.has(x)));
    o.more = r.more;
  }
  const next = o.ids[o.at + 1];
  if (!next) return;
  kept = Promise.resolve({ ...o, at: o.at + 1, next });
  return next;
}
