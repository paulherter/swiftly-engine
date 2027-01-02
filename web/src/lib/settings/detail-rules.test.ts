import { describe, expect, it } from 'vitest';
import { detailList, detailNote } from './detail-rules';
describe('the values for an unusual setup', () => {
  it('automatic stands first with what the server took, a saved value of before stays in the list', () => {
    expect(detailList(2, [1, 2, 4], 3, String)).toEqual([[null, 'Automatic · 2'], [1, '1'], [2, '2'], [3, '3'], [4, '4']]);
    expect(detailList(true, [true, false], null, (v) => (v ? 'on' : 'off'))).toEqual([[null, 'Automatic · on'], [true, 'on'], [false, 'off']]);
  });
  it('the row says how many were changed, and nothing when none was', () => {
    expect([detailNote([null, undefined]), detailNote([null, false]), detailNote([3, 'none'])]).toEqual(['', '1 changed', '2 changed']);
  });
});
