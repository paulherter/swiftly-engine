// Which pictures were on the screen before. The browser has them, but tells a new <img> so only a moment later: without this every cover
// faded in again on each visit of a page.
const had = new Set<string>();
const MOST = 4000;

export const wasShown = (url: string): boolean => had.has(url);
export function nowShown(url: string): string {
  had.delete(url);
  had.add(url);
  if (had.size > MOST) had.delete(had.values().next().value as string);
  return url;
}
