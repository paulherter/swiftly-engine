/** A folder on a disk, also as "Standard (/media/filme)": its end tells it from its neighbours, so a short line cuts it at the start. */
export const isPath = (s: string | undefined): boolean => !!s && /^([^/\\]* \()?(\/|\\\\|[A-Za-z]:[\\/])./.test(s);

/** The same path without its first folders: "/a/b/c" -> "…/b/c" -> "…/c"; null when only the folder itself is left. */
export function shorter(s: string): string | null {
  const [, before, path] = /^([^/\\]*\()?(.*)$/s.exec(s)!;
  const at = [...path.matchAll(/[/\\](?=[^/\\)])/g)].map((m) => m.index);
  // The first separator that has something other than the dots before it.
  const cut = at.find((i) => /[^/\\]/.test(path.slice(0, i).replace('…', '')));
  return cut === undefined ? null : `${before ?? ''}…${path.slice(cut)}`;
}

/** For a text that may take some lines: a path too long even for those loses its first folders, never its end. */
export function keepEnd(el: HTMLElement, full: string) {
  if (!isPath(full)) return;
  const text = [...el.childNodes].find((n) => n.nodeType === 3 && n.textContent!.trim());
  let left: string | null = full;
  // Measured once it is on the screen: a menu is built before it opens.
  const seen = new ResizeObserver(() => {
    // The letters reach a little over their line; a line more is much more.
    while (text && left && el.scrollHeight > el.clientHeight + 4) if ((left = shorter(left))) text.textContent = left;
  });
  seen.observe(el);
  return { destroy: () => seen.disconnect() };
}
