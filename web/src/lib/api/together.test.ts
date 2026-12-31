import { beforeEach, describe, expect, it, vi } from 'vitest';
import { call, together } from './core';

let sent: { method: string; done: (n: number) => void }[] = [];
beforeEach(() => {
  sent = [];
  vi.stubGlobal('location', { href: 'http://server.test/web/' });
  vi.stubGlobal('document', { cookie: '' });
  vi.stubGlobal('fetch', (_: string, o: { method: string }) => new Promise((ok) => sent.push({ method: o.method, done: (n) => ok(new Response(JSON.stringify({ n }))) })));
});

describe('a read several parts of a page ask for', () => {
  it('goes out once and answers all of them', async () => {
    const both = [together('/one'), together('/one')];
    expect(sent.length).toBe(1);
    sent[0].done(1);
    expect(await Promise.all(both)).toEqual([{ n: 1 }, { n: 1 }]);
  });
  it('is asked again once it has been answered', async () => {
    const first = together('/two');
    sent[0].done(1);
    await first;
    void together('/two');
    expect(sent.length).toBe(2);
  });
  it('is asked again after a write, even while the old one is on its way', async () => {
    const old = together<{ n: number }>('/three');
    const write = call('PUT', '/three', {});
    const now = together<{ n: number }>('/three');
    expect(sent.map((s) => s.method)).toEqual(['GET', 'PUT', 'GET']);
    sent[0].done(1);
    expect((await old).n).toBe(1);
    sent[2].done(2);
    sent[1].done(0);
    await write;
    expect((await now).n).toBe(2);
    void together('/three');
    expect(sent.length).toBe(4);
  });
});
