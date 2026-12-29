// The play queue as plain values (port of the Swiftly Music app's swiftly-queue/queue.rs). No playback in here: the player asks
// what comes next and says when it is time, so every rule is testable without a sound. Every entry has its own id: the same
// song may stand twice ("play next" on the running song) and then it must be clear which of the two is meant.
import type { RepeatMode, TrackRow } from './api/music';

export type EntryId = number;
export interface Entry { id: EntryId; track: TrackRow }
export interface Queue {
  entries: Entry[];
  /** the order before shuffle, by entry id (what shuffle off returns to) */
  origin: EntryId[];
  position: number | null;
  shuffled: boolean;
  repeat: RepeatMode;
  nextId: EntryId;
}
export type Rng = () => number;

export const emptyQueue = (): Queue => ({ entries: [], origin: [], position: null, shuffled: false, repeat: 'off', nextId: 1 });

function shuffleInPlace<T>(a: T[], rng: Rng): void {
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(rng() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
}

function fresh(q: Queue, tracks: TrackRow[]): { entries: Entry[]; nextId: EntryId } {
  let id = q.nextId;
  return { entries: tracks.map((track) => ({ id: id++, track })), nextId: id };
}

export const current = (q: Queue): Entry | undefined => (q.position == null ? undefined : q.entries[q.position]);
export const upcoming = (q: Queue): Entry[] => (q.position == null ? [] : q.entries.slice(q.position + 1));
export const played = (q: Queue): Entry[] => (q.position == null ? [] : q.entries.slice(0, q.position));

/** Where "next" leads: at the end with repeat back to the start, but never onto itself (one song only: it starts over). */
export function nextEntry(q: Queue): Entry | undefined {
  if (q.position == null || q.entries.length === 0) return undefined;
  if (q.position + 1 < q.entries.length) return q.entries[q.position + 1];
  if (q.repeat === 'off' || q.entries.length <= 1) return undefined;
  return q.entries[0];
}

export function previousEntry(q: Queue): Entry | undefined {
  if (q.position == null || q.entries.length === 0) return undefined;
  if (q.position > 0) return q.entries[q.position - 1];
  if (q.repeat === 'off' || q.entries.length <= 1) return undefined;
  return q.entries[q.entries.length - 1];
}

/** Whether the running song starts over at its end: with "one", and with "all" when it is the only song. */
export const repeatsCurrent = (q: Queue): boolean => current(q) !== undefined && (q.repeat === 'one' || (q.repeat === 'all' && q.entries.length === 1));

/** Refill and start at `start`. Shuffled, the chosen song stands first and the rest follows in random order; without a chosen song the first is random too. */
export function setQueue(q: Queue, tracks: TrackRow[], start: number | undefined, shuffle: boolean, rng: Rng = Math.random): Queue {
  const { entries, nextId } = fresh(q, tracks);
  const base = { ...q, nextId, shuffled: shuffle, origin: entries.map((e) => e.id) };
  if (entries.length === 0) return { ...base, entries: [], position: null };
  const begin = start === undefined ? undefined : Math.min(Math.max(start, 0), entries.length - 1);
  if (shuffle) {
    if (begin === undefined) {
      const all = [...entries];
      shuffleInPlace(all, rng);
      return { ...base, entries: all, position: 0 };
    }
    const rest = entries.filter((_, i) => i !== begin);
    shuffleInPlace(rest, rng);
    return { ...base, entries: [entries[begin], ...rest], position: 0 };
  }
  return { ...base, entries, position: begin ?? 0 };
}

/** Directly after the running entry, in the order given (also in the original order, so they stay "next" after shuffle off). */
export function playNext(q: Queue, tracks: TrackRow[]): Queue {
  const { entries: add, nextId } = fresh(q, tracks);
  if (add.length === 0) return q;
  if (q.position == null) return { ...q, nextId, entries: add, origin: add.map((e) => e.id), position: 0 };
  const running = current(q)!.id;
  const entries = [...q.entries.slice(0, q.position + 1), ...add, ...q.entries.slice(q.position + 1)];
  const at = q.origin.indexOf(running);
  const ids = add.map((e) => e.id);
  const origin = at >= 0 ? [...q.origin.slice(0, at + 1), ...ids, ...q.origin.slice(at + 1)] : [...q.origin, ...ids];
  return { ...q, nextId, entries, origin };
}

export function addToEnd(q: Queue, tracks: TrackRow[]): Queue {
  const { entries: add, nextId } = fresh(q, tracks);
  if (add.length === 0) return q;
  return { ...q, nextId, entries: [...q.entries, ...add], origin: [...q.origin, ...add.map((e) => e.id)], position: q.position ?? 0 };
}

const at = (q: Queue, id: EntryId) => q.entries.findIndex((e) => e.id === id);

/** To the next entry; at the end without repeat the queue stays as it is (`undefined`). */
export function advance(q: Queue): Queue | undefined {
  const n = nextEntry(q);
  return n ? { ...q, position: at(q, n.id) } : undefined;
}
export function goBack(q: Queue): Queue | undefined {
  const p = previousEntry(q);
  return p ? { ...q, position: at(q, p.id) } : undefined;
}
export function jumpTo(q: Queue, id: EntryId): Queue | undefined {
  const i = at(q, id);
  return i < 0 ? undefined : { ...q, position: i };
}

/** Takes an entry out. Never the running one: that goes through `advance`. */
export function remove(q: Queue, id: EntryId): Queue {
  const i = at(q, id);
  if (i < 0 || i === q.position) return q;
  return { ...q, entries: q.entries.filter((e) => e.id !== id), origin: q.origin.filter((o) => o !== id), position: q.position != null && i < q.position ? q.position - 1 : q.position };
}

/** Moves an upcoming entry to another place among the upcoming ones (`to` counts from the first upcoming, 0 = next). */
export function moveEntry(q: Queue, id: EntryId, to: number): Queue {
  if (q.position == null) return q;
  const i = at(q, id);
  if (i <= q.position) return q;
  const entries = [...q.entries];
  const [entry] = entries.splice(i, 1);
  const lowest = q.position + 1;
  entries.splice(Math.min(Math.max(lowest + to, lowest), entries.length), 0, entry);
  // Not shuffled: the play order is the original order, so shuffle on and off again must not undo the move.
  return { ...q, entries, origin: q.shuffled ? q.origin : entries.map((e) => e.id) };
}

export function clearUpcoming(q: Queue): Queue {
  if (q.position == null) return q;
  const entries = q.entries.slice(0, q.position + 1);
  const keep = new Set(entries.map((e) => e.id));
  return { ...q, entries, origin: q.origin.filter((o) => keep.has(o)) };
}

/** Shuffle on or off without the running song breaking off. On: only what still comes is shuffled. Off: back to the original order, going on after the running song. */
export function setShuffle(q: Queue, on: boolean, rng: Rng = Math.random): Queue {
  if (on === q.shuffled) return q;
  if (q.position == null) return { ...q, shuffled: on };
  if (on) {
    const rest = q.entries.slice(q.position + 1);
    shuffleInPlace(rest, rng);
    return { ...q, shuffled: true, entries: [...q.entries.slice(0, q.position + 1), ...rest] };
  }
  const running = current(q)!.id;
  const byId = new Map(q.entries.map((e) => [e.id, e]));
  const ordered: Entry[] = [];
  for (const id of q.origin) {
    const e = byId.get(id);
    if (e) {
      ordered.push(e);
      byId.delete(id);
    }
  }
  ordered.push(...[...byId.values()].sort((a, b) => a.id - b.id));
  return { ...q, shuffled: false, entries: ordered, position: Math.max(0, ordered.findIndex((e) => e.id === running)) };
}

/** A tap on the repeat button: off, all, one, off. */
export const nextRepeat = (r: RepeatMode): RepeatMode => (r === 'off' ? 'all' : r === 'all' ? 'one' : 'off');

/** The server's stored queue as a queue (entries get fresh ids; the server keeps the play order, so `origin` is that order). */
export function fromServer(tracks: TrackRow[], index: number, shuffle: boolean, repeat: RepeatMode): Queue {
  const { entries, nextId } = fresh(emptyQueue(), tracks);
  return { entries, origin: entries.map((e) => e.id), position: entries.length === 0 ? null : Math.min(Math.max(index, 0), entries.length - 1), shuffled: shuffle, repeat, nextId };
}

/** What PUT /music/queue takes. */
export const toServer = (q: Queue) => ({ trackIds: q.entries.map((e) => e.track.id), index: q.position ?? 0, shuffle: q.shuffled, repeat: q.repeat });
