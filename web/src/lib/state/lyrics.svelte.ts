import { ApiError, v1 } from '../api/client';
import type { TrackLyrics } from '../api/music';
import { lyricIndexAt } from '../music-rules';
import type { Load } from './load';
import { music } from './music-player.svelte';

/** The words of the running song, once for the card, the column and the full player: they ask the server together. */
class Lyrics {
  load = $state.raw<Load<TrackLyrics>>({ kind: 'empty' });
  #of = '';
  // Songs seen in this tab: going back and forth never waits twice.
  #seen = new Map<string, TrackLyrics>();

  /** For a component that shows them: loads the ones of the running song while it is there. */
  follow(): void {
    $effect(() => {
      const id = music.book ? '' : (music.now?.id ?? '');
      // Only the song decides, never what was loaded: a song without words would ask for itself again and again.
      if (id === this.#of) return;
      this.#of = id;
      if (id) void this.ask(id);
      else this.load = { kind: 'empty' };
    });
  }
  async ask(id: string): Promise<void> {
    this.#of = id;
    const hit = this.#seen.get(id);
    if (hit) return this.#show(hit);
    this.load = { kind: 'loading' };
    try {
      const data = await v1.trackLyrics(id);
      this.#seen.set(id, data);
      if (this.#seen.size > 24) this.#seen.delete(this.#seen.keys().next().value as string);
      if (this.#of === id) this.#show(data);
    } catch (e) {
      if (this.#of === id) this.load = e instanceof ApiError && e.kind === 'offline' ? { kind: 'offline' } : { kind: 'error', message: '' };
    }
  }
  #show(d: TrackLyrics) {
    this.load = d.lines.length ? { kind: 'ready', data: d } : { kind: 'empty' };
  }
  get lines() {
    return this.load.kind === 'ready' ? this.load.data.lines : [];
  }
  get synced(): boolean {
    return this.load.kind === 'ready' && this.load.data.synced;
  }
  #starts = $derived(this.lines.map((l) => l.startMs));
  /** The line sung now, -1 before the first one or without times. */
  current = $derived(this.synced ? lyricIndexAt(this.#starts, music.positionMs) : -1);
}
export const lyrics = new Lyrics();
