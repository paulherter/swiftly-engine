import { beforeEach, describe, expect, it, vi } from 'vitest';

const server = vi.hoisted(() => ({ ids: [] as string[] }));
vi.mock('./api/client', () => ({
  v1: {
    playlist: async (_: string, q: { limit: number; cursor?: string }) => {
      const at = Number(q.cursor?.slice(1) ?? 0);
      const end = at + q.limit;
      return { items: server.ids.slice(at, end).map((id) => ({ item: { id } })), nextCursor: end < server.ids.length ? `o${end}` : null };
    }
  }
}));
const many = (n: number) => Array.from({ length: n }, (_, i) => `t${i}`);

describe('what follows in a playlist', () => {
  let o: typeof import('./play-order');
  beforeEach(async () => {
    vi.resetModules();
    o = await import('./play-order');
  });

  it('goes on when the title that ended has left the list', async () => {
    server.ids = ['a', 'b', 'c'];
    await o.startIn('l', 'a');
    server.ids = ['b', 'c'];
    expect(await o.nextIn('l', 'a')).toBe('b');
    await o.startIn('l', 'b');
    server.ids = ['c'];
    expect(await o.nextIn('l', 'b')).toBe('c');
    await o.startIn('l', 'c');
    server.ids = [];
    expect(await o.nextIn('l', 'c')).toBeUndefined();
  });

  it('plays a title that stands there twice twice, and not for ever', async () => {
    server.ids = ['a', 'b', 'a', 'c'];
    await o.startIn('l', 'a');
    const heard = ['a'];
    for (let next = await o.nextIn('l', 'a'); next && heard.length < 9; next = await o.nextIn('l', next)) {
      heard.push(next);
      await o.startIn('l', next);
    }
    expect(heard).toEqual(['a', 'b', 'a', 'c']);
  });

  it('goes past the first 500', async () => {
    server.ids = many(1100);
    await o.startIn('l', 't499');
    expect(await o.nextIn('l', 't499')).toBe('t500');
    await o.startIn('l', 't998');
    server.ids = server.ids.filter((x) => x !== 't999');
    expect(await o.nextIn('l', 't998')).toBe('t999');
    server.ids = server.ids.filter((x) => x !== 't998');
    await o.startIn('l', 't999');
    expect(await o.nextIn('l', 't999')).toBe('t1000');
  });

  it('takes the new order when somebody starts anew', async () => {
    server.ids = ['a', 'b', 'c'];
    await o.startIn('l', 'a');
    server.ids = ['a', 'c', 'b'];
    await o.startIn('l', 'a');
    expect(await o.nextIn('l', 'a')).toBe('c');
  });
});
