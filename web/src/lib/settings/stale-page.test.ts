// A page left open for days: the server takes these settings only as a whole, and somebody changed them elsewhere since.
import { beforeEach, expect, it, vi } from 'vitest';
import type { ArrService, WishRights } from '../api/admin';

const old = { id: 'a', kind: 'radarr', name: 'Radarr', url: 'http://old:7878', is4k: false, isDefault: true, profileId: 1, tags: [] } as unknown as ArrService;
let service = old;
let rights = { perm: 1, quotaInherit: true } as WishRights;
const slow = () => new Promise((r) => setTimeout(r, 5));
const admin = {
  arr: vi.fn(async () => [service]),
  arrUpdate: vi.fn(async (_id: string, b: Partial<ArrService>) => void (service = { ...service, ...b })),
  people: async () => ({ users: [{ id: 'p', name: 'kid', isAdmin: false }], timeZone: 'UTC' }),
  libraries: async () => [],
  requests: async () => ({ source: 'builtin' }),
  wishRights: vi.fn(async () => (await slow(), rights)),
  wishSetRights: vi.fn(async (_id: string, b: Partial<WishRights>) => (await slow(), void (rights = { ...rights, ...b })))
};
vi.mock('../api/admin', () => ({ admin }));
vi.mock('../parts/toast', () => ({ toast: vi.fn() }));
const { arr } = await import('./arr.svelte');
const { one } = await import('./person.svelte');

beforeEach(() => {
  service = old;
  rights = { perm: 1, quotaInherit: true } as WishRights;
});

it('keeps the new address of Radarr when an old page flips a switch', async () => {
  await arr.load();
  service = { ...old, url: 'http://new:7878', profileId: 9 } as ArrService;
  await arr.set(arr.all[0], { isDefault: false });
  expect(service).toMatchObject({ url: 'http://new:7878', profileId: 9, isDefault: false });
});

it('keeps a right and a limit given elsewhere when an old page gives another right', async () => {
  await one.load('p');
  rights = { perm: 1 | 4, quotaInherit: false, quotaMovies: 3, quotaDays: 7 } as WishRights;
  await one.setRights({ perm: 1 | 2 });
  expect(rights).toMatchObject({ perm: 1 | 2 | 4, quotaInherit: false, quotaMovies: 3 });
});

it('keeps both of two quick changes', async () => {
  await one.load('p');
  const a = one.setRights({ perm: 1 | 2 });
  const b = one.setRights({ perm: 1 | 2 | 8 });
  await Promise.all([a, b]);
  expect(rights.perm).toBe(1 | 2 | 8);
});
