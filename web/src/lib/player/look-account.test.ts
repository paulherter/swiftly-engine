import { describe, expect, it } from 'vitest';
import { loadAccountLook, lookPatch, mergeLook, saveAccountLook, type AccountLook } from './look-account';

const local: AccountLook = { size: 'normal', look: { colour: 'white', background: true, position: 'bottom' } };
const none = { subtitleSize: null, subtitleColour: null, subtitleBackground: null, subtitlePosition: null };

describe('subtitle look on the account', () => {
  it('keeps the browser value for everything the account never set', () => {
    expect(mergeLook(local, none)).toEqual(local);
    expect(mergeLook(local, undefined)).toEqual(local);
  });
  it('lets the account win field by field', () => {
    expect(mergeLook(local, { ...none, subtitleSize: 'large', subtitleBackground: false })).toEqual({ size: 'large', look: { colour: 'white', background: false, position: 'bottom' } });
    expect(mergeLook(local, { subtitleSize: 'small', subtitleColour: 'yellow', subtitleBackground: true, subtitlePosition: 'raised' })).toEqual({ size: 'small', look: { colour: 'yellow', background: true, position: 'raised' } });
  });
  it('ignores a value this build does not know', () => {
    expect(mergeLook(local, { subtitleSize: 'huge' as never, subtitleColour: 'pink' as never })).toEqual(local);
  });
  it('keeps "Sehr groß" and "Ohne" of this browser while the account holds their nearest', () => {
    const own: AccountLook = { size: 'xlarge', look: { colour: 'white', background: false, bare: true, position: 'bottom' } };
    expect(lookPatch({ size: 'xlarge' })).toEqual({ subtitleSize: 'large' });
    expect(mergeLook(own, { ...none, subtitleSize: 'large', subtitleBackground: false })).toEqual(own);
    expect(mergeLook(own, { ...none, subtitleSize: 'normal', subtitleBackground: true })).toEqual({ size: 'normal', look: { colour: 'white', background: true, position: 'bottom' } });
  });
  it('shows the browser value when the server does not answer', async () => {
    expect(await loadAccountLook(local, () => Promise.reject(new Error('offline')))).toEqual(local);
    expect(await loadAccountLook(local, () => Promise.resolve({ ...none, subtitleColour: 'grey' }))).toEqual({ size: 'normal', look: { colour: 'grey', background: true, position: 'bottom' } });
  });
  it('sends only what changed', async () => {
    expect(lookPatch({ size: 'large' })).toEqual({ subtitleSize: 'large' });
    expect(lookPatch({ look: { background: false } })).toEqual({ subtitleBackground: false });
    expect(lookPatch({ look: { colour: 'yellow', position: 'raised' } })).toEqual({ subtitleColour: 'yellow', subtitlePosition: 'raised' });
    const sent: unknown[] = [];
    expect(await saveAccountLook({ look: { position: 'raised' } }, async (p) => void sent.push(p))).toBe(true);
    expect(sent).toEqual([{ subtitlePosition: 'raised' }]);
  });
  it('a failed save is quiet and reports false', async () => {
    expect(await saveAccountLook({ size: 'small' }, () => Promise.reject(new Error('offline')))).toBe(false);
    expect(await saveAccountLook({}, () => Promise.reject(new Error('never called')))).toBe(true);
  });
});
