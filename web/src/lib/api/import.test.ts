import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.stubGlobal('localStorage', { removeItem() {}, getItem: () => null, setItem() {} });
vi.stubGlobal('location', { href: 'http://engine.test/web/' });
vi.stubGlobal('document', { cookie: '', documentElement: {} });
const { importApi, patience } = await import('./import');
const { ApiError } = await import('./core');

const asked: { url: string; method?: string; keepalive?: boolean; body: Record<string, unknown> | null }[] = [];
let answers: (() => Response)[] = [];
const json = (status: number, v: unknown) => () => new Response(JSON.stringify(v), { status });
const away = () => {
  throw new TypeError('fetch failed');
};
beforeEach(() => {
  asked.length = 0;
  patience.ms = 0;
  vi.stubGlobal('fetch', async (url: string, o: RequestInit) => {
    asked.push({ url, method: o.method, keepalive: o.keepalive, body: o.body ? JSON.parse(o.body as string) : null });
    return answers.shift()!();
  });
});
afterEach(() => expect(answers).toEqual([]));
const go = () => importApi.move({ source: 'jellyfin', mode: 'api', url: 'http://192.0.2.30:8096', token: 'k', dryRun: true });

it('stays with a long move until its report is there', async () => {
  answers = [json(202, { job: 'a1' }), json(202, { job: 'a1' }), away, json(200, { dry_run: true })];
  expect(await go()).toEqual({ dry_run: true });
  expect(asked[0].body?.background).toBe(true);
  expect(asked.slice(1).map((x) => x.url)).toEqual(Array(3).fill('http://engine.test/swiftly/v1/admin/import/jobs/a1'));
});
it('passes on why a long move failed', async () => {
  answers = [json(202, { job: 'a1' }), json(400, { code: 'invalid_request', message: 'the server took too long to answer' })];
  await expect(go()).rejects.toMatchObject({ kind: 'server', message: 'the server took too long to answer' });
});
it('gives up on a server that is gone', async () => {
  answers = [json(202, { job: 'a1' }), away, away, away, away];
  await expect(go()).rejects.toMatchObject({ kind: 'offline' });
  answers = [json(202, { job: 'a1' }), json(404, { code: 'not_found', message: 'x' })];
  await expect(go()).rejects.toBeInstanceOf(ApiError);
});

const search = { source: 'jellyfin', mode: 'api', url: 'http://192.0.2.30:8096', token: 'k', dryRun: true } as const;
const states = { step: 'states', done: 3, total: 25 } as const;
const ends = () => asked.filter((x) => x.method === 'DELETE');

it('says where the old server is', async () => {
  answers = [json(202, { job: 'a1', progress: { step: 'server', done: 0, total: 0 } }), json(202, { job: 'a1', progress: states }), json(200, {})];
  const seen: unknown[] = [];
  await importApi.move(search, { seen: (p) => seen.push(p) });
  expect(seen).toEqual([{ step: 'server', done: 0, total: 0 }, states]);
  expect(ends()).toEqual([]);
});
it('ends a look nobody waits for, and never a run that writes', async () => {
  for (const dryRun of [true, false]) {
    asked.length = 0;
    const gone = new AbortController();
    answers = [json(202, { job: 'a1' }), () => (gone.abort(), json(202, { job: 'a1' })()), ...(dryRun ? [json(200, null)] : [])];
    await expect(importApi.move({ ...search, dryRun }, { signal: gone.signal })).rejects.toBeTruthy();
    expect(ends().map((x) => [x.url, x.keepalive])).toEqual(dryRun ? [['http://engine.test/swiftly/v1/admin/import/jobs/a1', true]] : []);
  }
});
it('ends a look when the window closes', async () => {
  const page = new EventTarget();
  vi.stubGlobal('addEventListener', page.addEventListener.bind(page));
  vi.stubGlobal('removeEventListener', page.removeEventListener.bind(page));
  answers = [json(202, { job: 'a1' }), () => (page.dispatchEvent(new Event('pagehide')), json(200, {})()), json(200, null)];
  await importApi.move(search);
  expect(ends()).toHaveLength(1);
  page.dispatchEvent(new Event('pagehide'));
  expect(ends()).toHaveLength(1);
});
const over = json(400, { code: 'invalid_request', message: 'cancelled: the move was cancelled' });
it('starts a look again every time the server gave it up while the page slept, up to a limit', async () => {
  const slept = (n: number) => Array.from({ length: n }, (_, i) => [json(202, { job: `a${i}` }), over]).flat();
  answers = [...slept(4), json(202, { job: 'b' }), json(200, { dry_run: true })];
  expect(await go()).toEqual({ dry_run: true });
  answers = slept(11);
  await expect(go()).rejects.toMatchObject({ kind: 'offline' });
});
it('ends also a look that was started again', async () => {
  for (const when of ['asked', 'started'] as const) {
    asked.length = 0;
    const gone = new AbortController();
    const leave = (answer: () => Response) => () => (gone.abort(), answer());
    const last = json(202, { job: 'a2' });
    answers = [json(202, { job: 'a1' }), over, ...(when === 'asked' ? [last, leave(last)] : [leave(last)]), json(200, null)];
    await expect(importApi.move(search, { signal: gone.signal })).rejects.toBeTruthy();
    expect(ends().map((x) => x.url)).toContain('http://engine.test/swiftly/v1/admin/import/jobs/a2');
  }
});
