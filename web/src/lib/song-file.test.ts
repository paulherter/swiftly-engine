import { describe, expect, it } from 'vitest';
import type { MissingSong, RequestGroup, UnsureSong } from './api/playlists';
import { ApiError } from './api/core';
import { counted, decoded, groupWord, inTurn, placed } from './song-file';

const bytes = (...b: number[]) => new Uint8Array(b).buffer;
const gone = (id: string, before: number) => ({ id, before, title: id, artist: '', state: 'missing' }) as MissingSong;
const shown = (songs: number, missing: MissingSong[], more = false) => placed(songs, missing, more).map((r) => ('at' in r ? r.at : r.gone.id));

describe('a song file', () => {
  it('is read in the letters it was written in', () => {
    expect(decoded(bytes(0xef, 0xbb, 0xbf, 0xc3, 0xbc))).toBe('ü');
    expect(decoded(bytes(0xfc, 0x62))).toBe('üb');
    expect(decoded(bytes(0xff, 0xfe, 0xfc, 0))).toBe('ü');
  });

  it('counts what the person decided', () => {
    const u = (index: number, likely: boolean, isNew = true) => ({ index, likely, isNew, title: '', artist: '', options: [{ id: 'x', title: '', artist: '' }] }) as UnsureSong;
    const l = [u(1, true), u(2, false), u(3, true, false)];
    expect(counted({ found: 5, missing: 5 }, l, {}, false)).toEqual({ found: 7, missing: 6 });
    expect(counted({ found: 5, missing: 5 }, l, { 1: 'out', 2: 'x' }, true)).toEqual({ found: 6, missing: 5 });
  });
});

describe('missing songs', () => {
  it('stand in their place', () => {
    expect(shown(2, [gone('a', 0), gone('b', 1), gone('c', 1), gone('d', 2)])).toEqual(['a', 0, 'b', 'c', 1, 'd']);
    expect(shown(0, [gone('a', 0)])).toEqual(['a']);
  });
  it('wait for the rest of a long list', () => {
    expect(shown(2, [gone('a', 1), gone('d', 2), gone('e', 9)], true)).toEqual([0, 'a', 1]);
  });
  it('are never lost when a song went out', () => expect(shown(1, [gone('d', 3)])).toEqual([0, 'd']));
});

it('a group says how far it is', () => {
  const g = { state: 'running', total: 10, here: 4, coming: 1, waiting: 5, failed: 0, notFound: 0 } as RequestGroup;
  expect(groupWord(g)).toMatchObject({ text: expect.stringMatching(/4 .+ 10/), tone: 'run' });
  expect(groupWord({ ...g, held: 'limit' }).tone).toBe('wait');
  expect(groupWord({ ...g, here: 10, coming: 0, waiting: 0 }).tone).toBe('ok');
});

describe('a busy server', () => {
  const busy = () => new ApiError('server', 'x', 'rate_limited', 2, 429);
  it('is asked again after the time it names', async () => {
    const waits: number[] = [];
    let n = 0;
    const got = await inTurn(async () => { if (++n < 3) throw busy(); return 'ok'; }, () => true, async (ms) => void waits.push(ms));
    expect([got, waits]).toEqual(['ok', [2000, 2000]]);
  });
  it('is called busy in the end, never the fault of the person', async () => {
    let n = 0;
    const failed = inTurn(async () => { n++; throw busy(); }, () => true, async () => {});
    await expect(failed).rejects.toMatchObject({ code: 'overloaded' });
    expect(n).toBe(6);
  });
  it('is left alone once the sheet is closed', async () => {
    let n = 0;
    let open = true;
    await expect(inTurn(async () => { n++; throw busy(); }, () => open, async () => void (open = false))).rejects.toMatchObject({ code: 'rate_limited' });
    expect(n).toBe(1);
  });
});
