import { describe, expect, it } from 'vitest';
import { DEFAULT_LOOK, groundOf, lookVars, normalizeLook, readSubLook, withGround, writeSubLook } from './sublook';

const mem = (v: string | null) => ({ getItem: () => v });

describe('subtitle look', () => {
  it('falls back to today\'s look for nothing, junk or a blocked store', () => {
    expect(readSubLook(mem(null))).toEqual(DEFAULT_LOOK);
    expect(readSubLook(mem('{oops'))).toEqual(DEFAULT_LOOK);
    expect(readSubLook({ getItem: () => { throw new Error('blocked'); } })).toEqual(DEFAULT_LOOK);
    expect(normalizeLook({ colour: 'pink', background: 'yes', position: 'top' })).toEqual(DEFAULT_LOOK);
  });
  it('reads what was written and keeps valid parts of a half answer', () => {
    let saved = '';
    writeSubLook({ colour: 'yellow', background: false, position: 'raised' }, { setItem: (_k, v) => (saved = v) });
    expect(readSubLook(mem(saved))).toEqual({ colour: 'yellow', background: false, position: 'raised' });
    expect(normalizeLook({ colour: 'grey' })).toEqual({ colour: 'grey', background: true, position: 'bottom' });
    expect(() => writeSubLook(DEFAULT_LOOK, { setItem: () => { throw new Error('blocked'); } })).not.toThrow();
  });
  it('knows three backgrounds: none, shadow, box', () => {
    for (const g of ['none', 'shadow', 'box'] as const) expect(groundOf(normalizeLook(withGround(DEFAULT_LOOK, g)))).toBe(g);
    expect(lookVars(withGround(DEFAULT_LOOK, 'none'))).toMatchObject({ '--sub-bg': 'transparent', '--sub-shadow': 'none' });
    expect(lookVars(withGround(DEFAULT_LOOK, 'shadow'))['--sub-shadow']).not.toBe('none');
  });
  it('maps to the Player colours and the box', () => {
    expect(lookVars({ colour: 'yellow', background: true, position: 'bottom' })).toMatchObject({ '--sub-color': '#ffe45c', '--sub-bg': 'rgba(0, 0, 0, 0.8)', '--sub-shadow': 'none' });
    expect(lookVars({ colour: 'grey', background: false, position: 'bottom' })['--sub-bg']).toBe('transparent');
  });
});
