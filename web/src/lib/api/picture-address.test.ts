import { beforeEach, expect, it, vi } from 'vitest';
import type { Item } from './types';
import { imageUrl, stillUrl } from './items';

beforeEach(() => vi.stubGlobal('location', { href: 'http://server.test/web/' }));
const title = (rev: number, tag?: string) => ({ id: 's1', rev, images: tag === undefined ? undefined : { primary: { tag } } }) as Pick<Item, 'id' | 'rev' | 'images'>;

it('a new episode or a found mark leaves the address of a picture as it was', () => {
  expect(stillUrl(title(6, 'a'))).toBe(stillUrl(title(5, 'a')));
});
it('a new picture has a new address', () => {
  expect(stillUrl(title(5, 'b'))).not.toBe(stillUrl(title(5, 'a')));
});
it('a picture without a mark goes by the number of the title', () => {
  expect(stillUrl(title(5, ''))).toContain('tag=5');
});
it('every kind goes by its own mark', () => {
  const of = { rev: 5, images: { primary: { tag: 'p' }, backdrop: { tag: 'b' }, logo: { tag: 'l' }, thumb: { tag: 't' } } };
  for (const kind of ['primary', 'backdrop', 'logo', 'thumb'] as const) expect(imageUrl('s1', kind, 320, of)).toContain(`tag=${kind[0]}`);
  expect(imageUrl('s1', 'banner', 320, of)).toContain('tag=5');
});
