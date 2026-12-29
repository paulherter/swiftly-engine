import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// A switch sits inside forms (the rights sheet): without type="button" a tap submits the form and closes the sheet.
describe('Toggle', () => {
  it('is a plain button, never a submit button', () => {
    const src = readFileSync(new URL('./Toggle.svelte', import.meta.url), 'utf8');
    expect(src).toMatch(/<button type="button" class="toggle"/);
  });
});

// An indented row of buttons must not be 100% wide plus its indent: the page then scrolls sideways at phone width.
describe('request rows at phone width', () => {
  it('fit the width with their indent', () => {
    expect(readFileSync(new URL('./music/MusicWish.svelte', import.meta.url), 'utf8')).toMatch(/import '\.\.\/wish\.css'/);
    const src = readFileSync(new URL('./wish.css', import.meta.url), 'utf8');
    const phone = src.slice(src.indexOf('@media (max-width: 759px)'), src.indexOf('/* the sheets */'));
    // the indent is a grid column beside a column that may shrink, never a margin or padding on top of a full width
    expect(phone).toMatch(/\.wrow:has\(> \.wpic\):has\(> \.wacts\) \{\s*display: grid;\s*grid-template: auto 1fr \/ 58px minmax\(0, 1fr\);/);
    for (const [rule] of phone.matchAll(/[^{}]*\.wacts[^{}]*\{[^}]*\}/g)) expect(rule).not.toMatch(/(margin|padding)(-left|-inline)?:/);
  });
});
