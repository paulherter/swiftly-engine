import { v1 } from '../api/client';
import type { MissingSongs } from '../api/playlists';

const NONE: MissingSongs = { songs: [], mayRequest: false };
const AGAIN = 15_000;
const open = new Set<MissingOf>();
/** A file was added to this playlist: a page that shows it looks again. */
export const songsCame = (playlist: string): void => open.forEach((m) => m.id === playlist && m.came());

/** What is missing in the playlist on the page. While songs are on their way it asks again; `came`: some took their place. */
export class MissingOf {
  id = '';
  now = $state.raw<MissingSongs>(NONE);
  came: () => void;
  #asked = 0;

  /** `imported`: only then is there anything to ask for. */
  constructor(id: () => string, imported: () => boolean, came: () => void) {
    this.came = () => (came(), void this.look());
    $effect(() => {
      this.id = id();
      this.now = NONE;
      open.add(this);
      const timer = setInterval(() => {
        const g = this.now.group;
        if (!document.hidden && g?.state === 'running' && g.waiting + g.coming > 0) void this.look(came);
      }, AGAIN);
      return () => (clearInterval(timer), void open.delete(this));
    });
    $effect(() => {
      if (id() && imported()) void this.look();
    });
  }

  async look(came?: () => void): Promise<void> {
    const [id, n] = [this.id, ++this.#asked];
    try {
      const next = await v1.missingSongs(id);
      if (id !== this.id || n !== this.#asked) return;
      const less = next.songs.length < this.now.songs.length;
      this.now = next;
      if (less) came?.();
    } catch {
      // The playlist stands without them; the next look brings them.
    }
  }
}
