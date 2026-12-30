import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.stubGlobal('localStorage', { removeItem() {}, getItem: () => null, setItem() {} });
vi.stubGlobal('location', { href: 'http://engine.test/web/' });
vi.stubGlobal('document', { cookie: '', documentElement: {} });
const { importApi, patience } = await import('./import');
const { ApiError } = await import('./core');

const asked: { url: string; body: Record<string, unknown> | null }[] = [];
let answers: (() => Response)[] = [];
const json = (status: number, v: unknown) => () => new Response(JSON.stringify(v), { status });
const away = () => {
  throw new TypeError('fetch failed');
};
beforeEach(() => {
  asked.length = 0;
  patience.ms = 0;
  vi.stubGlobal('fetch', async (url: string, o: RequestInit) => {
    asked.push({ url, body: o.body ? JSON.parse(o.body as string) : null });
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
