import { describe, expect, it } from 'vitest';
import type { PlayDecision } from '../api/admin';
import { t } from '../i18n';
import { decisionLine, ran, why } from './decision-line';

const d = (reasons: string[], more: Partial<PlayDecision> = {}): PlayDecision => ({ at: 1, user: 'Mara', app: 'Infuse', title: 'Metropolis', method: 'original', reasons, originalTaken: false, ...more });

describe('why a film ran as it did', () => {
  it('is one sentence, with what stood in the way', () => {
    expect(why(d(['fits_limit']))).toBe(t('Passt durch die Leitung'));
    expect(why(d(['bitrate_too_high', 'transcoding_off']))).toBe(t('{why}, aber {block}', { why: t('Zu viel Datenrate'), block: t('Transcoding ist aus') }));
    expect(why(d(['no_free_slot'])).charAt(0)).toMatch(/[A-Z]/);
    expect(why(d(['bitrate_unknown']))).toBe(t('Datenrate der Datei unbekannt'));
    expect(why(d(['hdr_unsupported', 'dolby_vision_unconvertible']))).toContain(t('dieses Dolby Vision geht nicht'));
  });
  it('shows a new word as it is', () => {
    expect(why(d(['something_new']))).toBe('something_new');
    expect(why(d(['toString']))).toBe('toString');
    expect(ran(d([], { method: 'other' }))).toBe('other');
  });
  it('says when the app took the original all the same', () => {
    const o = d(['bitrate_too_high'], { method: 'picture_converted', originalTaken: true });
    expect([ran(o), why(o)]).toEqual([t('Original'), t('App hat trotzdem das Original geholt')]);
  });
  it('leaves out who is not known', () => {
    expect(decisionLine(d(['no_limit'], { user: null }))).toBe(`Infuse · ${t('Passt so')}`);
  });
});
