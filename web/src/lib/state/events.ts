import { api } from '../api/core';
import { retryMs } from '../remote-rules';

/** What the engine says on `/events`; every message has a `type`. */
export type Said = { type: string } & Record<string, unknown>;

/** The one connection of this browser to the engine's events, for everything that wants to hear of a change.
 *  It is open while somebody holds it and the page can be seen, or while a player here takes commands: the film may run on
 *  in a tab nobody looks at. */
export class Events {
  /** The engine has answered on this connection: what it knows arrives by itself. */
  up = false;
  #ws: WebSocket | undefined;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #tries = 0;
  #held = 0;
  /** How far the changes of the library were heard: a new connection goes on from there. */
  #cursor = '';
  /** The commands this page takes, null = nobody can steer it. */
  #commands: string[] | null = null;
  #ears = new Map<string, Set<(m: Said) => void>>();
  #links = new Set<(up: boolean) => void>();

  /** Keeps the connection; the returned function lets go of it. */
  hold(): () => void {
    if (this.#held++ === 0) {
      document.addEventListener('visibilitychange', this.#seen);
      this.#seen();
    }
    let mine = true;
    return () => {
      if (!mine) return;
      mine = false;
      if (--this.#held > 0) return;
      document.removeEventListener('visibilitychange', this.#seen);
      this.#close();
    };
  }
  on(type: string, hear: (m: Said) => void): () => void {
    const l = this.#ears.get(type) ?? new Set();
    this.#ears.set(type, l.add(hear));
    return () => void l.delete(hear);
  }
  /** Says which commands this page takes from the other devices of the person; null takes it back. It holds as long as the
   *  connection, so a closed page is never offered anywhere. */
  control(commands: string[] | null) {
    this.#commands = commands;
    if (this.up) this.#announce();
    if (this.#held) this.#seen();
  }
  #announce = () => this.#ws?.send(JSON.stringify({ type: 'control', commands: this.#commands ?? [] }));
  /** Tells when the connection stands and when it is lost (not when the page is hidden: nobody looks then). */
  onLink(hear: (up: boolean) => void): () => void {
    this.#links.add(hear);
    return () => void this.#links.delete(hear);
  }

  #wanted = () => this.#commands !== null || document.visibilityState === 'visible';
  #seen = () => (this.#wanted() ? this.#open() : this.#close());
  #close() {
    clearTimeout(this.#timer);
    const ws = this.#ws;
    this.#ws = undefined;
    this.up = false;
    ws?.close();
  }
  #open() {
    if (this.#ws || !this.#held) return;
    clearTimeout(this.#timer);
    const ws = new WebSocket(api('/events').replace(/^http/, 'ws'));
    this.#ws = ws;
    // The sign-in cookie stands in for the token.
    ws.onopen = () => ws.send(JSON.stringify({ type: 'hello', topics: ['sessions', 'requests', 'changes'], ...(this.#cursor ? { cursor: this.#cursor } : {}) }));
    ws.onmessage = (e) => {
      if (this.#ws !== ws) return;
      const m = JSON.parse(String(e.data)) as Said;
      this.#tries = 0;
      if (!this.up) {
        this.up = true;
        if (this.#commands) this.#announce();
        for (const hear of [...this.#links]) hear(true);
      }
      if (m.type === 'ping') ws.send('{"type":"pong"}');
      else if (m.type === 'welcome') this.#cursor ||= String(m.cursor ?? '');
      else if (m.type === 'changes') this.#cursor = String(m.cursor ?? this.#cursor);
      else if (m.type === 'resync_required') this.#cursor = '';
      for (const hear of [...(this.#ears.get(m.type) ?? [])]) hear(m);
    };
    ws.onclose = (e) => {
      if (this.#ws !== ws) return;
      this.#ws = undefined;
      this.up = false;
      for (const hear of [...this.#links]) hear(false);
      // 4001 and 4003: signed out or not allowed. The next normal call says so; asking again changes nothing.
      if (e.code === 4001 || e.code === 4003) return;
      this.#timer = setTimeout(() => this.#wanted() && this.#open(), retryMs(this.#tries++));
    };
  }
}
export const events = new Events();
