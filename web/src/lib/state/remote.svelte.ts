import { remoteApi } from '../api/remote';
import { placeNow, playingOn, targets, type RemoteDevice } from '../remote-rules';
import { events } from './events';
import { news, type Change } from './library-news.svelte';

/** The other devices of this person, as the engine tells them on `/events`: what runs there, and the commands to it. */
class Remote {
  #devices = $state.raw<RemoteDevice[]>([]);
  /** when the engine said it (clock of this browser) */
  #saidAt = $state(0);
  #now = $state(0);

  targets = $derived(targets(this.#devices));
  device = $derived(playingOn(this.#devices));
  playing = $derived(this.device?.nowPlaying ?? null);
  place = $derived(this.playing ? placeNow(this.playing, this.#saidAt, this.#now) : 0);

  /** Listens while the page can be seen; the returned function ends it. */
  listen(): () => void {
    const off = [
      events.on('sessions', (m) => this.#say((m.sessions as RemoteDevice[] | undefined) ?? [])),
      // The one place that hears what comes into the library and goes out of it: it listens on every page.
      events.on('changes', (m) => news.hear((m.changes as Change[] | undefined) ?? [])),
      events.on('resync_required', () => news.ask()),
      events.onLink((up) => !up && (this.#devices = [])),
      events.hold()
    ];
    const tick = setInterval(() => (this.#now = Date.now()), 500);
    return () => {
      clearInterval(tick);
      off.forEach((end) => end());
      this.#devices = [];
    };
  }
  #say(l: RemoteDevice[]) {
    this.#saidAt = this.#now = Date.now();
    this.#devices = l;
  }
  /** Shows a command at once; what the device says next replaces it. */
  #as(change: { paused?: boolean; positionMs?: number }) {
    const id = this.device?.id;
    const positionMs = this.place;
    this.#say(this.#devices.map((d) => (d.id === id && d.nowPlaying ? { ...d, nowPlaying: { ...d.nowPlaying, positionMs, ...change } } : d)));
  }
  async #send(run: (id: string) => Promise<{ delivered: number }>, change: { paused?: boolean; positionMs?: number }) {
    const d = this.device;
    if (!d) return;
    const before = { paused: d.nowPlaying.paused, positionMs: this.place };
    this.#as(change);
    try {
      if ((await run(d.id)).delivered > 0) return;
    } catch {
      /* the same as not delivered */
    }
    this.#as(before);
    throw new Error('not delivered');
  }
  toggle = () => {
    const on = !this.playing?.paused;
    return this.#send((id) => remoteApi.pause(id, on), { paused: on });
  };
  seek = (ms: number) => {
    const to = Math.max(0, Math.min(ms, this.playing?.runtimeMs ?? ms));
    return this.#send((id) => remoteApi.seek(id, to), { positionMs: to });
  };
}
export const remote = new Remote();
