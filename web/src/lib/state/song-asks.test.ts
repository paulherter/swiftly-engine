import { expect, it } from 'vitest';
import type { OutSong } from '../api/music';
import { askedOf, hearing, told } from './song-asks.svelte';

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
