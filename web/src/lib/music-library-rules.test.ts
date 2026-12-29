import { describe, expect, it } from 'vitest';
import { mixed, type LibRow } from './music-library-rules';

const row = (kind: LibRow['kind'], id: string, date: number): LibRow => ({ kind, id, name: id, line: '', date, key: id });
const ids = (l: LibRow[]) => l.map((x) => x.id).join('');

describe('the library as one list', () => {
  const lists = [row('playlist', 'b', 20), row('playlist', 'x', 90), row('playlist', 'e', 50)];
  const albums = [row('album', 'c', 60), row('album', 'd', 40)];
  it('puts the playlists between the albums by date', () => expect(ids(mixed(lists, albums, false, 'newest'))).toBe('xcedb'));
  it('puts them there by name', () => expect(ids(mixed(lists, albums, false, 'alpha'))).toBe('bcdex'));
  it('holds back what may still move while more albums follow', () => expect(ids(mixed(lists, albums, true, 'newest'))).toBe('xced'));
  it('a page more never moves a row that stands', () => {
    const first = mixed(lists, albums, true, 'newest');
    const then = mixed(lists, [...albums, row('album', 'a', 10)], false, 'newest');
    expect(ids(then).startsWith(ids(first))).toBe(true);
  });
  it('without albums the playlists stand alone', () => expect(ids(mixed(lists, [], false, 'newest'))).toBe('xeb'));
});
