/** The text in the search field, shared by the top bar and the search page, the page the search was started from, and the last words. */
const HISTORY = 'swiftly-recent-searches';
const read = (): string[] => {
  try {
    const v = JSON.parse(localStorage.getItem(HISTORY) ?? '[]');
    return Array.isArray(v) ? v.filter((x) => typeof x === 'string').slice(0, 8) : [];
  } catch {
    return [];
  }
};
class SearchState {
  text = $state('');
  /** Where the search was started from (path and query); Esc in the empty field returns there. */
  origin = '';
  /** The search was opened from the music half: its bar and tabs stay. */
  music = $state(false);
  /** What was looked for last, kept in this browser. */
  recent = $state<string[]>(read());

  /** A word counts once it is sent off, or once one of its results is opened. */
  remember() {
    const w = this.text.trim();
    if (w) this.keep([w, ...this.recent.filter((x) => x.toLowerCase() !== w.toLowerCase())].slice(0, 8));
  }
  keep(next: string[]) {
    this.recent = next;
    try {
      localStorage.setItem(HISTORY, JSON.stringify(next));
    } catch {
      /* private window: the list lives until the page closes */
    }
  }
}
export const search = new SearchState();
