import { describe, expect, it } from 'vitest';
import { needsPlate } from './logo-tone';

type Px = [number, number, number, number];
const none: Px = [0, 0, 0, 0];
const black: Px = [0, 0, 0, 255];
const navy: Px = [0, 20, 80, 255];
const white: Px = [255, 255, 255, 255];
const orange: Px = [250, 125, 25, 255];
const picture = (...px: Px[]) => px.flat();

describe('needsPlate', () => {
  it('gives a dark logo on a transparent ground a plate', () => {
    expect(needsPlate(picture(black, none, none, black), 2)).toBe(true);
    expect(needsPlate(picture(navy, none, none, navy), 2)).toBe(true);
  });

  it('leaves light and coloured logos alone', () => {
    expect(needsPlate(picture(white, none, none, white), 2)).toBe(false);
    expect(needsPlate(picture(orange, none, none, orange), 2)).toBe(false);
  });

  it('gives a bright sign with a dark word a plate', () => {
    expect(needsPlate(picture(orange, orange, none, none, navy, none), 6)).toBe(true);
  });

  it('does not count a light figure inside a coloured sign', () => {
    const row = (...inner: Px[]) => [orange, ...inner, orange, none];
    const sign = [row(orange, orange, orange), row(white, white, white), row(white, white, white), row(white, white, white), row(orange, orange, orange)];
    const words: Px[] = [navy, none, navy, none, navy];
    expect(needsPlate(picture(...sign.flatMap((r, y) => [...r, words[y]])), 7)).toBe(true);
  });

  it('leaves a light logo with a small dark part alone', () => {
    expect(needsPlate(picture(white, white, none, none, navy, none), 6)).toBe(false);
  });

  it('leaves a picture with its own ground alone', () => {
    expect(needsPlate(picture(black, black, black, white), 2)).toBe(false);
    expect(needsPlate(picture(none, none, none, none, none, black, black, none, none, black, black, none, none, none, none, none), 4)).toBe(false);
  });

  it('leaves an empty picture alone', () => {
    expect(needsPlate(picture(none, none), 2)).toBe(false);
  });
});
