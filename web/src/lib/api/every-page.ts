/** Every item of a paged list, for a list that is shown whole. */
export async function everyPage<T>(get: (cursor?: string) => Promise<{ items: T[]; nextCursor?: string }>): Promise<T[]> {
  const all: T[] = [];
  let cursor: string | undefined;
  do {
    const page = await get(cursor);
    all.push(...page.items);
    cursor = page.items.length ? page.nextCursor : undefined;
  } while (cursor);
  return all;
}
