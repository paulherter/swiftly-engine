import { afterEach, beforeEach, expect, it, vi } from 'vitest';
vi.mock('../api/core', () => ({ api: (p: string) => `https://home.example/swiftly/v1${p}` }));
import { Events } from './events';

class Socket {
  static all: Socket[] = [];
  sent: string[] = [];
  closed = false;
  onopen = () => {};
  onmessage = (_: { data: string }) => {};
  onclose = (_: { code: number }) => {};
  constructor(public url: string) {
    Socket.all.push(this);
  }
  send(s: string) {
    this.sent.push(s);
  }
  close() {
    this.closed = true;
  }
  say(m: object) {
    this.onmessage({ data: JSON.stringify(m) });
  }
}
let seen: (() => void) | undefined;
const page = { visibilityState: 'visible', addEventListener: (_: string, f: () => void) => (seen = f), removeEventListener: () => (seen = undefined) };
beforeEach(() => {
  vi.useFakeTimers();
  Socket.all = [];
  page.visibilityState = 'visible';
  vi.stubGlobal('document', page);
  vi.stubGlobal('WebSocket', Socket);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('two that listen share one connection, the last one to go closes it', () => {
  const e = new Events();
  const a = e.hold();
  const b = e.hold();
  expect(Socket.all.map((s) => s.url)).toEqual(['wss://home.example/swiftly/v1/events']);
  const [s] = Socket.all;
  s.onopen();
  expect(JSON.parse(s.sent[0])).toEqual({ type: 'hello', topics: ['sessions', 'requests', 'changes'] });
  const heard: unknown[] = [];
  e.on('request', (m) => heard.push(m.request));
  expect(e.up).toBe(false);
  s.say({ type: 'welcome' });
  expect(e.up).toBe(true);
  s.say({ type: 'request', request: { id: 'a' } });
  s.say({ type: 'ping' });
  expect(heard).toEqual([{ id: 'a' }]);
  expect(s.sent[1]).toBe('{"type":"pong"}');
  a();
  a();
  expect(s.closed).toBe(false);
  b();
  expect(s.closed).toBe(true);
});

it('a lost connection comes back by itself, one that is not allowed stays away', () => {
  const e = new Events();
  const links: boolean[] = [];
  e.onLink((up) => links.push(up));
  e.hold();
  Socket.all[0].say({ type: 'welcome' });
  Socket.all[0].onclose({ code: 1006 });
  expect([e.up, links]).toEqual([false, [true, false]]);
  vi.advanceTimersByTime(60_000);
  expect(Socket.all).toHaveLength(2);
  Socket.all[1].onclose({ code: 4001 });
  vi.advanceTimersByTime(600_000);
  expect(Socket.all).toHaveLength(2);
});

it('closes while the page is hidden and opens again after it', () => {
  const e = new Events();
  e.hold();
  page.visibilityState = 'hidden';
  seen?.();
  expect(Socket.all[0].closed).toBe(true);
  page.visibilityState = 'visible';
  seen?.();
  expect(Socket.all).toHaveLength(2);
});

it('a page with a player says which commands it takes, on every connection, and stays reachable while hidden', () => {
  const e = new Events();
  e.hold();
  const said = (s: Socket) => s.sent.map((m) => JSON.parse(m)).filter((m) => m.type === 'control');
  const [a] = Socket.all;
  a.onopen();
  e.control(['PlayState']);
  expect(said(a)).toEqual([]);
  a.say({ type: 'welcome' });
  expect(said(a)).toEqual([{ type: 'control', commands: ['PlayState'] }]);
  page.visibilityState = 'hidden';
  seen?.();
  expect(a.closed).toBe(false);
  // The connection breaks while nobody looks: it comes back and says it again.
  a.onclose({ code: 1006 });
  vi.advanceTimersByTime(60_000);
  const b = Socket.all[1];
  b.say({ type: 'welcome' });
  expect(said(b)).toHaveLength(1);
  // The player is left: nothing holds the hidden page's connection any more.
  e.control(null);
  expect(said(b)[1]).toEqual({ type: 'control', commands: [] });
  expect(b.closed).toBe(true);
});

it('a new connection goes on where the changes were heard last, and starts over when the engine says so', () => {
  const e = new Events();
  e.hold();
  const hello = () => {
    const s = Socket.all.at(-1)!;
    s.onopen();
    return JSON.parse(s.sent[0]).cursor;
  };
  const again = () => {
    Socket.all.at(-1)!.onclose({ code: 1006 });
    vi.advanceTimersByTime(60_000);
  };
  expect(hello()).toBeUndefined();
  Socket.all[0].say({ type: 'welcome', cursor: 'c1' });
  Socket.all[0].say({ type: 'changes', changes: [], cursor: 'c2' });
  again();
  expect(hello()).toBe('c2');
  Socket.all[1].say({ type: 'welcome', cursor: 'c9' });
  Socket.all[1].say({ type: 'resync_required' });
  again();
  expect(hello()).toBeUndefined();
});
