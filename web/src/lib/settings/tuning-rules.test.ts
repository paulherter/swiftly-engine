import { describe, expect, it } from 'vitest';
import { offCard, offCardOf, ownTuning, withOffCard, withTuning } from './tuning-rules';

describe('what an unusual card or processor needs', () => {
  it('reads and writes the steps that leave the card, and keeps the rest', () => {
    const now = { card: '/dev/dri/renderD129', decodeOff: ['av1'], toneMapOnCpu: true, filtersOnCpu: false, cpuCrf: 20 };
    expect(offCardOf(now)).toEqual(['av1', 'toneMapOnCpu']);
    expect(withOffCard(now, ['hevc10', 'filtersOnCpu'])).toEqual({ card: '/dev/dri/renderD129', decodeOff: ['hevc10'], toneMapOnCpu: false, filtersOnCpu: true, cpuCrf: 20 });
    for (const [k] of offCard()) expect(offCardOf(withOffCard({}, [k])), k).toEqual([k]);
  });
  it('leaves a value out when it goes back to automatic', () => {
    expect(withTuning({ cpuCrf: 20, cpuThreads: 4 }, 'cpuCrf', null)).toEqual({ cpuThreads: 4 });
    expect(withTuning({}, 'aheadSeconds', 60)).toEqual({ aheadSeconds: 60 });
  });
  it('counts only what somebody set', () => {
    const set = (v: Parameters<typeof ownTuning>[0]) => ownTuning(v).filter((x) => x !== null).length;
    expect([set(undefined), set({}), set({ decodeOff: [], toneMapOnCpu: false, filtersOnCpu: false, lowPowerOff: false }), set({ lowPowerOff: true, cpuPreset: 'fast' })]).toEqual([0, 0, 0, 2]);
  });
});
