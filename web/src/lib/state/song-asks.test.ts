import { expect, it, vi } from 'vitest';
import { v1 } from '../api/client';
import type { OutSong } from '../api/music';
import { toast } from '../parts/toast';
import { askedOf, askSong, hearing, told } from './song-asks.svelte';

vi.mock('../parts/toast', () => ({ toast: vi.fn() }));

const song = (requested?: OutSong['requested']): OutSong => ({ mbid: 's', title: 'Glut', artists: [], requested });
const list = (s: OutSong) => ({ available: true, items: [s] });

it('takes the last word: what is asked in a sheet, then what the server says after that', async () => {
  expect(askedOf(song())).toBeNull();
  told('s', { id: 'r1', state: 'pending' });
  expect(askedOf(song())?.state).toBe('pending');
  await hearing(async () => list(song({ id: 'r1', state: 'processing' })));
  expect(askedOf(song())?.state).toBe('processing');
  // Taken back somewhere else: the server no longer has it, and a list from before does not bring it back.
  await hearing(async () => list(song()));
  expect(askedOf(song({ id: 'r1', state: 'processing' }))).toBeNull();
});

it('does not let an answer from before undo what was done meanwhile', async () => {
  await hearing(async () => {
    told('s', { id: 'r2', state: 'pending' });
    return list(song());
  });
  expect(askedOf(song())?.id).toBe('r2');
});

it('a press on a song asks for it, says so at once and takes it back with the reason when it fails', async () => {
  const s: OutSong = { mbid: 'one', title: 'Glut', artists: [{ name: 'Ada' }] };
  let answer: (r: unknown) => void = () => {};
  let fail: (e: unknown) => void = () => {};
  const send = vi.spyOn(v1, 'musicRequest').mockImplementation(() => new Promise((yes, no) => ((answer = yes as typeof answer), (fail = no))));
  const first = askSong(s, true);
  expect(askedOf(s)?.state).toBe('approved');
  void askSong(s, true);
  expect(send.mock.calls).toEqual([['track', 'one', 'Glut', 'Ada']]);
  fail(new Error('away'));
  await first;
  expect([askedOf(s), vi.mocked(toast).mock.calls.length]).toEqual([null, 1]);
  const second = askSong(s, false);
  expect(askedOf(s)?.state).toBe('pending');
  answer({ id: 'r9', state: 'processing', songFrom: { otherSongs: 11 } });
  await second;
  expect(askedOf(s)?.songFrom?.otherSongs).toBe(11);
  // A list knows only how it stands; how many come along is not forgotten for that.
  await hearing(async () => list({ ...s, requested: { id: 'r9', state: 'processing' } }));
  expect(askedOf(s)?.songFrom?.otherSongs).toBe(11);
});
