import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/core';
import type { DeleteAnswer, DeleteFile, DeletePart, DeletePreview } from '../api/types';

const toast = vi.hoisted(() => vi.fn());
vi.mock('../parts/toast', () => ({ toast }));
const { Removal } = await import('./removal.svelte');
const { news } = await import('../state/library-news.svelte');

const file = (id: string, more: Partial<DeleteFile> = {}): DeleteFile => ({ id, path: `${id}.mkv`, kind: 'video', needsTick: false, bytes: 9, count: 1, onlyWith: null, ...more });
const odd = (id: string, more: Partial<DeleteFile> = {}) => file(id, { path: `${id}.srt`, kind: 'subtitle', needsTick: true, ...more });
const part = (id: string, season: number): DeletePart => ({ id, season, quality: 'hd', picture: 'hd', service: 'Sonarr', way: 'sonarr', files: 4, episodes: 4, bytes: 9, downloads: [], requests: 0, requestIds: [], possible: true, why: null, code: null, values: null, stays: [], list: [file(`${id}-v`)] });
const none = { why: null, code: null, values: null };
const look = (parts = [part('a', 1), part('b', 2)], more: Partial<DeletePreview> = {}): DeletePreview => ({ fingerprint: 'f1', item: { id: 's', kind: 'series', title: 'S' }, running: false, possible: true, ...none, parts, ...more });
const running = look([], { running: true, possible: false, code: 'delete_running', fingerprint: '' });
const answer = (more: Partial<DeleteAnswer> = {}): DeleteAnswer => ({ done: true, text: null, code: null, values: null, parts: [{ id: 'a', season: 1, quality: 'hd', files: 4, bytes: 9, left: 0, ...none }], stays: [], requests: 0, downloads: 0, itemGone: false, gone: [], left: [], ...more });
const offline = () => new ApiError('offline', 'x');

let n = 0;
/** Each call takes the next answer of its list, the last one stays. */
function made(looks: (DeletePreview | Error)[], sends: (DeleteAnswer | Error)[] = [], about = {}) {
  const next = <T,>(l: (T | Error)[]) => vi.fn(async () => { const x = l.length > 1 ? l.shift()! : l[0]; if (x instanceof Error) throw x; return x as T; });
  const api = { deletePreview: next(looks), deleteTitle: next(sends) };
  return { api, r: new Removal({ id: `s${++n}`, title: 'S', kind: 'series' }, api as never, 1, about) };
}
beforeEach(() => toast.mockClear());

describe('a delete', () => {
  it('sends the ticked parts of the list that was seen, and never twice', async () => {
    const { api, r } = made([look()], [answer()]);
    await r.look();
    await r.send();
    expect(api.deleteTitle).not.toHaveBeenCalled(); // nothing is ticked
    r.choose(['a']);
    await Promise.all([r.send(), r.send()]);
    expect(api.deleteTitle.mock.calls).toEqual([[r.item.id, 'f1', ['a'], ['a-v']]]);
    expect(r.view.kind).toBe('done');
    expect(news.has(r.item.id)).toBe(false);
  });
  it('that takes the whole title takes it out of every list', async () => {
    const { r } = made([look()], [answer({ itemGone: true })]);
    await r.look();
    r.choose(['a']);
    await r.send();
    expect(news.has(r.item.id)).toBe(true);
  });
  it('that broke off keeps the rest ticked, says so and waits for a press', async () => {
    const { api, r } = made([look(), look([part('b', 2)], { fingerprint: 'f2' })], [answer({ done: false }), answer()]);
    await r.look();
    r.choose(['a', 'b']);
    await r.send();
    expect(r.broke?.answer.done).toBe(false);
    expect([r.view.kind, r.picked, r.repeat]).toEqual(['choose', ['b'], true]);
    expect(api.deleteTitle).toHaveBeenCalledTimes(1);
    await r.send();
    expect(api.deleteTitle.mock.calls[1]).toEqual([r.item.id, 'f2', ['b'], ['b-v']]);
  });
  it('that broke off keeps its report when another season opens it, and ticks that one', async () => {
    const both = [part('b', 2), part('c', 3)];
    for (const end of [answer({ done: false }), offline()]) {
      const { api, r } = made([look(both)], [end, answer()], { season: 2 });
      await r.look();
      expect(r.picked).toEqual(['b']);
      await r.send();
      r.left();
      r.back({ season: 2 });
      await vi.waitFor(() => expect([r.view.kind, r.picked]).toEqual(['choose', ['b']]));
      r.left();
      r.back({ season: 3 });
      await vi.waitFor(() => expect([r.view.kind, r.picked, r.repeat]).toEqual(['choose', ['c'], false]));
      expect(!!r.broke).toBe(!(end instanceof Error));
      await r.send();
      expect(api.deleteTitle.mock.calls[1]).toEqual([r.item.id, 'f1', ['c'], ['c-v']]);
    }
  });
  it('that breaks off after another season was opened ticks that one, too', async () => {
    const both = [part('b', 2), part('c', 3)];
    for (const end of [answer({ done: false }), new ApiError('server', 'x', 'tied_alone', 0, 400, { seasons: [3] })]) {
      const { r } = made([look(both)], [end], { season: 2 });
      await r.look();
      const over = r.send();
      r.left();
      r.back({ season: 3 });
      await over;
      expect([r.view.kind, r.picked, r.repeat]).toEqual(['choose', ['c'], false]);
    }
  });
  it('of a list that changed reads it again and deletes nothing', async () => {
    const { api, r } = made([look(), look([{ ...part('a', 1), files: 5 }, part('b', 2)])], [new ApiError('server', 'x', 'delete_changed', 0, 409)]);
    await r.look();
    r.choose(['a', 'b']);
    await r.send();
    expect([r.note, r.view.kind, r.picked]).toEqual(['changed', 'choose', []]);
    expect(api.deleteTitle).toHaveBeenCalledTimes(1);
  });
  it('of a film with one version that changed can be confirmed once more', async () => {
    const film = { ...part('a', 1), season: null };
    const one = (p: DeletePart, fingerprint: string) => look([p], { fingerprint, item: { id: 's', kind: 'movie', title: 'S' } });
    const { api, r } = made([one(film, 'f1'), one({ ...film, files: 5 }, 'f2')], [new ApiError('server', 'x', 'delete_changed', 0, 409), answer()]);
    await r.look();
    await r.send();
    expect([r.note, r.picked, r.view.kind]).toEqual(['changed', ['a'], 'choose']);
    expect(api.deleteTitle).toHaveBeenCalledTimes(1);
    await r.send();
    expect(api.deleteTitle.mock.calls[1]).toEqual([r.item.id, 'f2', ['a'], ['a-v']]);
  });
  it('a service that does not answer can be asked again, a title that is empty not', async () => {
    for (const [code, retry] of [['service_silent', true], ['service_key', true], ['title_empty', false]] as const) {
      const { r } = made([look([], { possible: false, code, why: 'x' })]);
      await r.look();
      expect(r.view).toMatchObject({ kind: 'stuck', retry });
    }
  });
  it('that leaves a file that may be the title never says deleted, also when the library has nothing of it any more', async () => {
    const left = answer({ done: false, code: 'version_left', values: { file: 'S.2160p.mkv' }, itemGone: true });
    const { r } = made([look(), new ApiError('server', 'not found', 'not_found', 0, 404)], [left]);
    await r.look();
    r.choose(['a', 'b']);
    await r.send();
    expect(r.view.kind).toBe('left');
    expect(r.broke?.answer.code).toBe('version_left');
    expect(news.has(r.item.id)).toBe(false);
    r.finish();
    expect(toast).not.toHaveBeenCalled();
    const shut = made([look(), new ApiError('server', 'not found', 'not_found', 0, 404)], [left]).r;
    await shut.look();
    shut.choose(['a']);
    const over = shut.send();
    shut.left();
    await over;
    expect(toast.mock.calls).toEqual([[expect.stringContaining('S.2160p.mkv'), 'warn']]);
  });
  it('without an answer claims nothing, looks again and sends nothing', async () => {
    for (const e of [offline(), new TypeError('half an answer'), new ApiError('server', 'x', 'internal', 0, 500)]) {
      const { api, r } = made([look(), offline(), look([part('b', 2)])], [e]);
      await r.look();
      r.choose(['a', 'b']);
      await r.send();
      expect([r.note, r.view.kind, r.picked]).toEqual(['lost', 'choose', ['b']]);
      expect(r.broke).toBe(null);
      expect(api.deleteTitle).toHaveBeenCalledTimes(1);
      expect(r.rev).toBeGreaterThan(0);
    }
  });
  it('that is refused keeps the list; without the right there is no other try', async () => {
    const tied = made([look()], [new ApiError('server', 'x', 'tied_alone', 0, 400, { seasons: [2] })]);
    await tied.r.look();
    tied.r.choose(['a']);
    await tied.r.send();
    expect(tied.r.view).toMatchObject({ kind: 'choose', problem: expect.stringMatching(/(Staffel|Season) 2/) });
    tied.r.choose(['a', 'b']);
    expect(tied.r.view).toMatchObject({ problem: '' });
    const no = made([look()], [new ApiError('server', 'not allowed', 'forbidden', 0, 403)]);
    await no.r.look();
    no.r.choose(['a']);
    await no.r.send();
    expect(no.r.view).toMatchObject({ kind: 'stuck', retry: false });
  });
  it('of a title that is already gone says that', async () => {
    const { r } = made([new ApiError('server', 'not found', 'not_found', 0, 404)]);
    await r.look();
    expect(r.view.kind).toBe('gone');
    expect(news.has(r.item.id)).toBe(true);
  });
});

describe('the list of files', () => {
  const withOdd = (...l: DeleteFile[]) => ({ ...part('a', 1), list: [file('a-v'), ...l] });
  it('goes back whole, and nothing is sent before every needed tick is there', async () => {
    const { api, r } = made([look([withOdd(odd('x'), odd('y')), part('b', 2)])], [answer()]);
    await r.look();
    r.choose(['a']);
    expect(r.missing.map((f) => f.id)).toEqual(['x', 'y']); // nothing is ticked beforehand
    await r.send();
    r.confirm(['x']);
    await r.send();
    expect(api.deleteTitle).not.toHaveBeenCalled();
    r.confirm(['x', 'y']);
    await r.send();
    expect(api.deleteTitle.mock.calls).toEqual([[r.item.id, 'f1', ['a'], ['a-v', 'x', 'y']]]);
  });
  it('counts only ticks of what is in sight: another choice takes the rest back', async () => {
    const { api, r } = made([look([withOdd(odd('x'), odd('d', { onlyWith: ['a', 'b'] })), { ...part('b', 2), list: [file('b-v'), odd('d', { onlyWith: ['a', 'b'] })] }])], [answer()]);
    await r.look();
    r.choose(['a']);
    r.confirm(['x', 'd', 'nobody']);
    expect(r.ticked).toEqual(['x']);
    r.choose(['a', 'b']);
    expect([r.ticked, r.missing.map((f) => f.id)]).toEqual([['x'], ['d']]);
    r.confirm(['x', 'd']);
    r.choose(['a']);
    expect(r.ticked).toEqual(['x']);
    await r.send();
    expect(api.deleteTitle.mock.calls[0]!.at(-1)).toEqual(['a-v', 'x']);
    const again = made([look([withOdd(odd('x')), part('b', 2)])]).r;
    await again.look();
    again.choose(['a']);
    again.confirm(['x']);
    again.choose(['b']);
    again.choose(['a']);
    expect(again.missing).toHaveLength(1);
  });
  for (const [code, status] of [['list_changed', 409], ['delete_changed', 409], ['list_unconfirmed', 400]] as const)
    it(`that is refused with ${code} is read again, no tick stays and nothing is sent by itself`, async () => {
      const l = look([withOdd(odd('x')), part('b', 2)]);
      const { api, r } = made([l, { ...l, fingerprint: 'f2' }], [new ApiError('server', 'x', code, 0, status, { file: 'neu.srt', files: 1 })]);
      await r.look();
      r.choose(['a', 'b']);
      r.confirm(['x']);
      await r.send();
      expect([api.deletePreview.mock.calls.length, api.deleteTitle.mock.calls.length]).toEqual([2, 1]);
      expect([r.note, r.view.kind, r.picked, r.ticked]).toEqual(['changed', 'choose', [], []]);
      expect(r.changed).toMatch(code === 'delete_changed' ? /^$/ : /neu\.srt.*(nichts gelöscht|Nothing was deleted)/);
      await r.send();
      expect(api.deleteTitle).toHaveBeenCalledTimes(1);
    });
  it('of a film with one version: it stays chosen, its files have to be ticked again', async () => {
    const one = look([{ ...withOdd(odd('x')), season: null }], { item: { id: 's', kind: 'movie', title: 'S' } });
    const { api, r } = made([one], [new ApiError('server', 'x', 'list_changed', 0, 409, { file: null })]);
    await r.look();
    r.confirm(['x']);
    await r.send();
    expect([r.picked, r.missing.map((f) => f.id)]).toEqual([['a'], ['x']]);
    await r.send();
    expect(api.deleteTitle).toHaveBeenCalledTimes(1);
  });
  it('after a break: a changed folder takes every tick, a silent service only those of the files', async () => {
    for (const [code, picked] of [['list_changed', []], ['service_gone', ['a']]] as const) {
      const l = look([withOdd(odd('x')), part('b', 2)]);
      const { r } = made([l], [answer({ done: false, code: 'delete_unfinished', parts: [{ id: 'a', season: 1, quality: 'hd', files: 1, bytes: 9, left: 3, why: 'x', code, values: null }] })]);
      await r.look();
      r.choose(['a']);
      r.confirm(['x']);
      await r.send();
      expect([r.picked, r.ticked]).toEqual([picked, []]);
    }
  });
  it('is missing from an older engine: nothing can be deleted, and looking again is offered', async () => {
    const { list: _, ...old } = part('a', 1);
    const { api, r } = made([look([old])]);
    await r.look();
    expect(r.view).toMatchObject({ kind: 'stuck', retry: true, text: expect.stringMatching(/Aktualisier|Update/) });
    await r.send();
    expect(api.deleteTitle).not.toHaveBeenCalled();
  });
});

describe('while the title is being deleted', () => {
  it('asks again until it is through, then shows what is there', async () => {
    const { api, r } = made([running, running, look([part('b', 2)])]);
    await r.look();
    expect(api.deletePreview).toHaveBeenCalledTimes(3);
    expect([r.view.kind, r.picked]).toEqual(['choose', []]);
    expect(r.rev).toBe(1);
  });
  it('stops asking once the window is closed', async () => {
    const { api, r } = made([running]);
    const over = r.look();
    await vi.waitFor(() => expect(r.view.kind).toBe('running'));
    r.left();
    await over;
    const asked = api.deletePreview.mock.calls.length;
    await new Promise((ok) => setTimeout(ok, 20));
    expect(api.deletePreview).toHaveBeenCalledTimes(asked);
  });
  it('a second delete starts nothing and waits', async () => {
    const { api, r } = made([look(), running, look()], [new ApiError('server', 'x', 'delete_running', 0, 409)]);
    await r.look();
    r.choose(['a']);
    await r.send();
    expect(api.deleteTitle).toHaveBeenCalledTimes(1);
    expect(r.view.kind).toBe('choose');
  });
});

describe('with the window closed', () => {
  it('the end is told in a line', async () => {
    const { r } = made([look()], [answer()]);
    await r.look();
    r.choose(['a']);
    const over = r.send();
    r.left();
    await over;
    expect(toast).toHaveBeenCalledTimes(1);
  });
  it('a delete that broke off is told as a warning, not as deleted', async () => {
    const { r } = made([look()], [answer({ done: false })]);
    await r.look();
    r.choose(['a']);
    const over = r.send();
    r.left();
    await over;
    expect(toast.mock.calls).toEqual([[expect.stringMatching(/noch nicht alles|Not everything/), 'warn']]);
  });
});
