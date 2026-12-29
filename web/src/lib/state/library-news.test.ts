import { describe, expect, it, vi } from 'vitest';
import { recall, remember } from './load';
import { news } from './library-news.svelte';

describe('what went out of the library', () => {
  it('leaves every list at once, and the pages ask once however much went', () => {
    vi.useFakeTimers();
    const rev = news.rev;
    remember('item:a', { kind: 'ready', data: 1 });
    news.hear([{ type: 'item_removed', id: 'a' }, { type: 'user_data' }]);
    news.hear([{ type: 'item_removed', id: 'b' }]);
    expect(news.still([{ id: 'a' }, { id: 'b' }, { id: 'c' }])).toEqual([{ id: 'c' }]);
    expect(recall('item:a')).toBeUndefined();
    vi.runAllTimers();
    expect(news.rev).toBe(rev + 1);
    news.hear([{ type: 'item_removed', id: 'a' }, { type: 'item', item: { id: 'c' } }]);
    vi.runAllTimers();
    expect(news.rev).toBe(rev + 1); // nothing new
    vi.useRealTimers();
  });
  it('what came back stands there again', () => {
    news.hear([{ type: 'item', item: { id: 'a' } }]);
    expect(news.has('a')).toBe(false);
    news.hear([{ type: 'item_removed', id: 'd' }, { type: 'item', item: { id: 'd' } }]);
    expect(news.has('d')).toBe(false);
  });
  it('a list with everything still there is the same list', () => {
    const l = [{ id: 'z' }];
    expect(news.still(l)).toBe(l);
  });
});
