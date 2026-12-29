import { describe, expect, it } from 'vitest';
import { edgeScroll, moved, slotAt, slotWhile } from './reorder-rules';

const boxes = [0, 1, 2, 3].map((n) => ({ left: (n % 2) * 110, top: Math.floor(n / 2) * 160, width: 100, height: 150 }));

describe('reorder rules', () => {
  it('finds the slot under the point, nearest centre in a gap', () => {
    expect(slotAt(boxes, 50, 50)).toBe(0);
    expect(slotAt(boxes, 160, 200)).toBe(3);
    expect(slotAt(boxes, 105, 155)).toBeGreaterThanOrEqual(0);
    expect(slotAt([], 1, 1)).toBe(-1);
  });
  it('makes room: tiles between from and to slide by one', () => {
    const slots = [0, 1, 2, 3, 4].map((i) => slotWhile(i, 1, 3));
    expect(slots).toEqual([0, 3, 1, 2, 4]);
    expect([0, 1, 2, 3, 4].map((i) => slotWhile(i, 3, 1))).toEqual([0, 2, 3, 1, 4]);
    expect([0, 1, 2].map((i) => slotWhile(i, 1, 1))).toEqual([0, 1, 2]);
  });
  it('slot preview equals the moved list', () => {
    const list = ['a', 'b', 'c', 'd', 'e'];
    const out = moved(list, 1, 3);
    list.forEach((v, i) => expect(out[slotWhile(i, 1, 3)]).toBe(v));
    expect(list).toEqual(['a', 'b', 'c', 'd', 'e']);
  });
  it('scrolls only near the edges, faster closer to them', () => {
    expect(edgeScroll(400, 800)).toBe(0);
    expect(edgeScroll(10, 800)).toBeLessThan(edgeScroll(60, 800));
    expect(edgeScroll(790, 800)).toBeGreaterThan(edgeScroll(750, 800));
    expect(edgeScroll(-5, 800)).toBe(-18);
  });
});
