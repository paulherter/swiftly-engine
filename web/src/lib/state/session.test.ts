import { describe, expect, it, vi } from 'vitest';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} });
vi.stubGlobal('location', new URL('http://nas.local:8090/web/'));

const { confirmUnauthorized, dropPendingImages } = await import('./session.svelte');
const answer = (status: number) => (async () => new Response(null, { status })) as unknown as typeof fetch;

describe('a 401 signs out only when /me agrees', () => {
  it('/me 401: signed out', async () => {
    const expire = vi.fn();
    await confirmUnauthorized(answer(401), expire);
    expect(expire).toHaveBeenCalledOnce();
  });
  it('/me 200: stays signed in', async () => {
    const expire = vi.fn();
    await confirmUnauthorized(answer(200), expire);
    expect(expire).not.toHaveBeenCalled();
  });
  it('no answer: stays signed in', async () => {
    const expire = vi.fn();
    await confirmUnauthorized((async () => { throw new TypeError('down'); }) as unknown as typeof fetch, expire);
    expect(expire).not.toHaveBeenCalled();
  });
});

describe('the profile picture is asked for only when there is one', () => {
  it('follows the own settings; a failed read keeps the initial', async () => {
    const { session } = await import('./session.svelte');
    await session.checkAvatar(async () => ({ hasAvatar: true }));
    expect(session.hasAvatar).toBe(true);
    await session.checkAvatar(async () => ({ hasAvatar: false }));
    expect(session.hasAvatar).toBe(false);
    session.hasAvatar = true;
    await session.checkAvatar(async () => { throw new Error('down'); });
    expect(session.hasAvatar).toBe(false);
  });
});

describe('a fresh sign-in', () => {
  it('says whose pages are kept for a reload from here on', async () => {
    const [{ session }, { reload }, { v1 }] = await Promise.all([import('./session.svelte'), import('./reload'), import('../api/client')]);
    const login = vi.spyOn(v1, 'login').mockResolvedValue({ user: { id: 'a', name: 'Ada', isAdmin: false } } as Awaited<ReturnType<typeof v1.login>>);
    const said = vi.spyOn(reload, 'signedIn');
    session.user = null;
    await session.signIn('Ada', 'test');
    expect(said).toHaveBeenCalledOnce();
    session.user = null;
    login.mockRestore();
    said.mockRestore();
  });
});

describe('sign-out stops pending image loads', () => {
  const img = (complete: boolean, src: string | null) => {
    const attrs: Record<string, string | null> = { src, srcset: 'x 2x' };
    return { complete, attrs, getAttribute: (k: string) => attrs[k] ?? null, removeAttribute: (k: string) => { attrs[k] = null; } };
  };
  it('drops the address of images still loading and leaves finished ones', () => {
    const loading = img(false, '/items/1/images/primary');
    const done = img(true, '/items/2/images/primary');
    const root = { querySelectorAll: () => [loading, done] } as unknown as Pick<Document, 'querySelectorAll'>;
    expect(dropPendingImages(root)).toBe(1);
    expect(loading.attrs.src).toBeNull();
    expect(loading.attrs.srcset).toBeNull();
    expect(done.attrs.src).toBe('/items/2/images/primary');
  });
  it('does nothing without a document', () => expect(dropPendingImages(undefined)).toBe(0));
});

describe('the administrator role as the server has it now', () => {
  it('follows what was given or taken since the sign-in, only for the same person', async () => {
    const { session } = await import('./session.svelte');
    session.user = { id: 'a', name: 'Mara', isAdmin: true };
    await session.checkRole(async () => ({ id: 'a', name: 'Mara', isAdmin: false }));
    expect(session.user.isAdmin).toBe(false);
    await session.checkRole(async () => ({ id: 'b', name: 'Tom', isAdmin: true }));
    expect(session.user.isAdmin).toBe(false);
    await session.checkRole(async () => { throw new Error('down'); });
    expect(session.user).toEqual({ id: 'a', name: 'Mara', isAdmin: false });
    session.user = null;
  });
});
