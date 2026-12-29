// Where the settings stand. They lie over the page they were opened from: that page stays built and keeps its place, and the router
// only knows their address beside it (`page.shallow`). Opened by address there is no page behind. The pages of the settings ask here
// for their address, never `page`: that is the page behind them.
import type { Component } from 'svelte';
import { features } from '../state/features.svelte';
import { musicFlag } from '../state/music.svelte';
import { place } from './place.svelte';

export type Address = { id: string; params: Record<string, string>; url: Pick<URL, 'hash'>; /** what counts as one page: a new one is built when it changes */ key: string };
/** `parts`: the page and the layouts around it, the outermost first. */
type Stand = Address & { parts: Component<Record<string, unknown>>[] };

export const inSettings = (route: string | null | undefined): boolean => /^\/settings(\/|$)/.test(route ?? '');

const files = import.meta.glob<{ default: Stand['parts'][number] }>('../../routes/settings/**/+{page,layout}.svelte');
const loaded = new Map<string, Stand['parts']>();

export async function loadPage(id: string): Promise<Stand['parts']> {
  const had = loaded.get(id);
  if (had) return had;
  const steps = id.split('/').slice(1).map((_, i, all) => `../../routes/${all.slice(0, i + 1).join('/')}`);
  const names = [...steps.map((s) => `${s}/+layout.svelte`), `${steps.at(-1)}/+page.svelte`].filter((n) => n in files);
  const [parts] = await Promise.all([Promise.all(names.map((n) => files[n]().then((m) => m.default))), id === '/settings/music' && musicKnown()]);
  loaded.set(id, parts);
  return parts;
}
/** Whether there is music decides who may see the page (routes/settings/music/+page.ts). */
async function musicKnown() {
  await features.known();
  if (features.musicFetch && !musicFlag.available) await musicFlag.refresh();
}

class Here {
  /** null = the settings are not there. While they leave it still says where they were. */
  at = $state.raw<Stand | null>(null);
  /** the route before this one, '' = they have just been opened */
  from = $state('');
  leaving = $state(false);
  /** a window over the page; on a phone they are the whole screen */
  wide = $state(true);
  #turn = 0;

  constructor() {
    if (typeof matchMedia === 'undefined') return;
    const q = matchMedia('(min-width: 760px)');
    this.wide = q.matches;
    q.addEventListener('change', () => (this.wide = q.matches));
  }

  /** They come, or go on to another of their pages. The old one stays until the new one is loaded. */
  show(next: Address) {
    const turn = ++this.#turn;
    const put = (parts: Stand['parts']) => {
      if (turn !== this.#turn) return;
      if (this.at?.key !== next.key) {
        this.from = this.leaving ? '' : (this.at?.id ?? '');
        place.title = null;
      }
      this.leaving = false;
      this.at = { ...next, parts };
    };
    const had = loaded.get(next.id);
    if (had) put(had);
    // The server has new files since this page was opened: the browser takes them by loading anew.
    else loadPage(next.id).then(put, () => loaded.size && location.reload());
  }
  /** The field of a form on the page itself that was typed into last; the ones in a sheet belong to the sheet. */
  #typed: HTMLInputElement | null = null;
  #sent = false;
  typing(e: Event) {
    const f = e.target;
    if (!(f instanceof HTMLInputElement) || !f.form || f.type === 'search' || f.closest('dialog')) return;
    [this.#typed, this.#sent] = [f, false];
  }
  sending() {
    this.#sent = true;
  }
  /** What was typed is not saved yet: a press beside the window or Escape must not throw it away. */
  get unsaved(): boolean {
    const f = this.#typed;
    return !!f?.isConnected && !!f.value && (!this.#sent || !!f.form?.querySelector('.ad-err'));
  }
  hide() {
    this.#turn++;
    if (this.at) this.leaving = true;
  }
  gone() {
    if (!this.leaving) return;
    this.at = null;
    this.leaving = false;
  }
}
export const here = new Here();
