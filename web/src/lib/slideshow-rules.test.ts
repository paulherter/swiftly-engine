import { describe, expect, it } from 'vitest';
import { nextPhoto } from './slideshow-rules';

const k = (...s: string[]) => s.map((kind) => ({ kind })) as { kind: 'photo' | 'video' }[];

describe('slideshow rules', () => {
  it('goes to the next photo', () => expect(nextPhoto(k('photo', 'photo'), 0)).toBe(1));
  it('skips clips', () => expect(nextPhoto(k('photo', 'video', 'video', 'photo'), 0)).toBe(3));
  it('ends after the last photo', () => {
    expect(nextPhoto(k('photo', 'photo'), 1)).toBe(-1);
    expect(nextPhoto(k('photo', 'video'), 0)).toBe(-1);
  });
});
