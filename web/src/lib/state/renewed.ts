/** A list as far as it was read: its rows, how many there are, and where it goes on. */
export type Rows<T> = { items: T[]; total: number; next: string | undefined };
type Page<T> = { items: T[]; total: number; nextCursor?: string };

/** A list that is shown again, asked for anew. When its beginning and its length are the same the rest most likely is, too: it stands
 *  at once, and `rest` reads it behind (for `settled`). Else it is read as far as it stood: a shorter one would throw the way back from a
 *  title to another place. */
export async function renewed<T extends { id: string }, P extends Page<T>>(old: Rows<T>, get: (cursor?: string) => Promise<P>): Promise<Rows<T> & { first: P; rest?: () => Promise<Rows<T>> }> {
  const first = await get();
  if (first.total === old.total && first.items.length <= old.items.length && first.items.every((x, i) => x.id === old.items[i].id))
    return { first, items: [...first.items, ...old.items.slice(first.items.length)], total: first.total, next: old.next, ...(first.items.length < old.items.length && { rest: () => read(first, old.items.length, get) }) };
  return { first, ...(await read(first, old.items.length, get)) };
}

/** Reads on from the first page until there are as many rows as there were. */
async function read<T extends { id: string }, P extends Page<T>>(first: P, length: number, get: (cursor?: string) => Promise<P>): Promise<Rows<T>> {
  const items = [...first.items];
  const had = new Set(items.map((x) => x.id));
  let { total, nextCursor: next } = first as Page<T>;
  while (next && items.length < length) {
    const p = await get(next);
    // Something may come in while it is read: what was on the page before is not shown twice.
    for (const x of p.items) if (!had.has(x.id)) (had.add(x.id), items.push(x));
    ({ total, nextCursor: next } = p as Page<T>);
  }
  return { items, total, next };
}

/** `now`, the list as it stands, with what was read behind it in the place of `was`; what it has grown by since stays below.
 *  Undefined when nothing is different. */
export function settled<T extends { id: string }>(now: Rows<T>, was: T[], fresh: Rows<T>): Rows<T> | undefined {
  if (JSON.stringify(fresh.items) === JSON.stringify(was)) return undefined;
  const known = new Set([...was, ...fresh.items].map((x) => x.id));
  const grown = now.items.length > was.length;
  return { items: [...fresh.items, ...now.items.filter((x) => !known.has(x.id))], total: fresh.total, next: grown ? now.next : fresh.next };
}
