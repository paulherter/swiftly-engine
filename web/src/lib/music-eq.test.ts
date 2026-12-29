import { describe, expect, it } from 'vitest';
import { EQ_BANDS, EQ_OFF, PRESET_BANDS, bandsOf, cleanBands, cleanChoice, graphStep, isActive, preampDb } from './music-eq';

describe('equaliser values', () => {
  it('every preset has one value per band, inside the range', () => {
    for (const b of Object.values(PRESET_BANDS)) {
      expect(b).toHaveLength(EQ_BANDS.length);
      for (const g of b) expect(Math.abs(g)).toBeLessThanOrEqual(12);
    }
  });
  it('off and a flat custom curve are not active', () => {
    expect(isActive(EQ_OFF)).toBe(false);
    expect(isActive({ preset: 'custom', custom: [0, 0, 0, 0, 0] })).toBe(false);
    expect(isActive({ preset: 'bass', custom: [0, 0, 0, 0, 0] })).toBe(true);
  });
  it('custom uses the sliders, a preset ignores them', () => {
    expect(bandsOf({ preset: 'custom', custom: [1, 2, 3, 4, 5] })).toEqual([1, 2, 3, 4, 5]);
    expect(bandsOf({ preset: 'bass', custom: [1, 2, 3, 4, 5] })).toEqual(PRESET_BANDS.bass);
  });
  it('odd stored values are cleaned', () => {
    expect(cleanBands([99, -99, 'x', 1.6])).toEqual([12, -12, 0, 2, 0]);
    expect(cleanChoice('junk')).toEqual(EQ_OFF);
    expect(cleanChoice({ preset: 'nope', custom: 3 }).preset).toBe('off');
    expect(cleanChoice({ preset: 'voice', custom: [1] }).custom).toEqual([1, 0, 0, 0, 0]);
  });
  it('the preamp takes off the strongest boost, never adds', () => {
    expect(preampDb([6, 4, 0, 0, 0])).toBe(-6);
    expect(preampDb([-3, -2, 0, 0, 0])).toBeCloseTo(0);
  });
});

describe('lazy graph', () => {
  it('stays unbuilt while the choice is off', () => {
    expect(graphStep('none', EQ_OFF)).toBe('nothing');
  });
  it('builds once when the sound first changes, then only updates (also back to off)', () => {
    expect(graphStep('none', { preset: 'bass', custom: EQ_OFF.custom })).toBe('build');
    expect(graphStep('ready', { preset: 'treble', custom: EQ_OFF.custom })).toBe('update');
    expect(graphStep('ready', EQ_OFF)).toBe('update');
  });
  it('a failed build is not tried again', () => {
    expect(graphStep('failed', { preset: 'bass', custom: EQ_OFF.custom })).toBe('nothing');
  });
});
