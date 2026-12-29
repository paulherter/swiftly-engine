import { describe, expect, it } from 'vitest';
import type { TrackRow } from './api/music';
import { addToEnd, advance, clearUpcoming, current, emptyQueue, goBack, jumpTo, moveEntry, nextEntry, nextRepeat, playNext, remove, repeatsCurrent, setQueue, setShuffle, toServer, upcoming } from './music-queue';

const tr = (id: string): TrackRow => ({ id, title: id, discNumber: 1, trackNumber: 1, isFavorite: false, played: false, playCount: 0 });
const five = ['a', 'b', 'c', 'd', 'e'].map(tr);
const ids = (q: { entries: { track: TrackRow }[] }) => q.entries.map((e) => e.track.id).join('');
// a fixed "random": counts up, so the shuffle is the same every run
const rng = () => {
  let n = 0.1;
  return () => ((n = (n * 7.3 + 0.37) % 1), n);
};

describe('queue', () => {
  it('starts at the chosen song', () => {
    const q = setQueue(emptyQueue(), five, 2, false);
    expect(current(q)?.track.id).toBe('c');
    expect(upcoming(q).length).toBe(2);
  });
  it('shuffled: the chosen song stands first, the rest in another order, nothing lost', () => {
    const q = setQueue(emptyQueue(), five, 3, true, rng());
    expect(current(q)?.track.id).toBe('d');
    expect(q.position).toBe(0);
    expect([...ids(q)].sort().join('')).toBe('abcde');
  });
  it('an empty list empties the queue', () => {
    const q = setQueue(setQueue(emptyQueue(), five, 0, false), [], undefined, false);
    expect(q.entries).toEqual([]);
    expect(q.position).toBeNull();
  });
  it('play next goes right after the running song, add goes to the end', () => {
    let q = setQueue(emptyQueue(), five, 1, false);
    q = playNext(q, [tr('x')]);
    q = addToEnd(q, [tr('y')]);
    expect(ids(q)).toBe('abxcdey');
    expect(current(q)?.track.id).toBe('b');
  });
  it('the same song twice stays two entries with two ids', () => {
    let q = setQueue(emptyQueue(), five, 0, false);
    q = playNext(q, [tr('a')]);
    expect(ids(q)).toBe('aabcde');
    expect(new Set(q.entries.map((e) => e.id)).size).toBe(6);
  });
  it('advance stops at the end without repeat, wraps with repeat all', () => {
    let q = setQueue(emptyQueue(), five, 4, false);
    expect(advance(q)).toBeUndefined();
    q = { ...q, repeat: 'all' };
    expect(current(advance(q)!)?.track.id).toBe('a');
  });
  it('one song: no next, it starts over with repeat all', () => {
    const q = { ...setQueue(emptyQueue(), [tr('a')], 0, false), repeat: 'all' as const };
    expect(nextEntry(q)).toBeUndefined();
    expect(repeatsCurrent(q)).toBe(true);
    expect(repeatsCurrent({ ...q, repeat: 'off' })).toBe(false);
  });
  it('back wraps to the end only with repeat', () => {
    const q = setQueue(emptyQueue(), five, 0, false);
    expect(goBack(q)).toBeUndefined();
    expect(current(goBack({ ...q, repeat: 'all' })!)?.track.id).toBe('e');
  });
  it('remove never takes the running entry and keeps the position on it', () => {
    let q = setQueue(emptyQueue(), five, 2, false);
    const run = current(q)!;
    expect(remove(q, run.id)).toBe(q);
    q = remove(q, q.entries[0].id);
    expect(ids(q)).toBe('bcde');
    expect(current(q)?.track.id).toBe('c');
  });
  it('move puts an upcoming entry among the upcoming ones only', () => {
    let q = setQueue(emptyQueue(), five, 1, false);
    q = moveEntry(q, q.entries[4].id, 0);
    expect(ids(q)).toBe('abecd');
    q = moveEntry(q, q.entries[0].id, 2); // a played one does not move
    expect(ids(q)).toBe('abecd');
  });
  it('clear upcoming keeps what played and what runs', () => {
    const q = clearUpcoming(setQueue(emptyQueue(), five, 2, false));
    expect(ids(q)).toBe('abc');
  });
  it('shuffle on keeps what played, shuffle off returns to the order and goes on after the running song', () => {
    let q = setQueue(emptyQueue(), five, 1, false);
    q = setShuffle(q, true, rng());
    expect(ids(q).slice(0, 2)).toBe('ab');
    expect(q.position).toBe(1);
    q = setShuffle(q, false);
    expect(ids(q)).toBe('abcde');
    expect(current(q)?.track.id).toBe('b');
  });
  it('jump goes to an entry by id', () => {
    const q = setQueue(emptyQueue(), five, 0, false);
    expect(current(jumpTo(q, q.entries[3].id)!)?.track.id).toBe('d');
    expect(jumpTo(q, 999)).toBeUndefined();
  });
  it('repeat cycles off, all, one, off', () => {
    expect(nextRepeat('off')).toBe('all');
    expect(nextRepeat('all')).toBe('one');
    expect(nextRepeat('one')).toBe('off');
  });
  it('is the body the server takes', () => {
    const q = { ...setQueue(emptyQueue(), five, 3, false), repeat: 'all' as const };
    expect(toServer(q)).toEqual({ trackIds: ['a', 'b', 'c', 'd', 'e'], index: 3, shuffle: false, repeat: 'all' });
  });
});
