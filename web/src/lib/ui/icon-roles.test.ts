import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import roles from './icon-roles.generated.json';
import tokens from '../../../../design/tokens.json';

// Icon sizes are roles from design/tokens.json ("icon-size"), never pixels. This lint fails on a raw size.
function files(dir: string): string[] {
  return readdirSync(dir).flatMap((f) => {
    const p = join(dir, f);
    return statSync(p).isDirectory() ? files(p) : /\.(svelte|css)$/.test(p) && !p.endsWith('tokens.generated.css') ? [p] : [];
  });
}
// The player draws Lucide components directly with its own capsule sizes; it is not on <Icon> yet.
const all = files('src').filter((f) => !f.endsWith('ui/Icon.svelte') && !f.includes('lib/player/') && !f.includes('routes/play/'));

describe('icon sizes are roles', () => {
  it('the generated roles match design/tokens.json', () => {
    const want = Object.fromEntries(Object.entries(tokens['icon-size']).map(([k, v]) => [k, parseInt(v, 10)]));
    expect(roles).toEqual(want);
  });
  it('no <Icon> takes a raw size', () => {
    for (const f of all.filter((x) => x.endsWith('.svelte'))) {
      for (const m of readFileSync(f, 'utf8').matchAll(/<Icon\b[^>]*>/g)) expect(m[0], `${f}: use role="..." instead of size`).not.toMatch(/\ssize=/);
    }
  });
  it('every role="..." is a known role', () => {
    for (const f of all.filter((x) => x.endsWith('.svelte'))) {
      for (const m of readFileSync(f, 'utf8').matchAll(/<Icon\b[^>]*?\srole="([^"]+)"/g)) expect(Object.keys(roles), `${f}: ${m[1]}`).toContain(m[1]);
    }
  });
  it('no CSS resizes an icon with raw pixels', () => {
    for (const f of all) {
      for (const m of readFileSync(f, 'utf8').matchAll(/([^{}]*\.icon\b[^{}]*)\{([^}]*)\}/g)) {
        expect(m[2], `${f}: ${m[1].trim()} sets a raw icon size, give the <Icon> a role`).not.toMatch(/(?<![-\w])(?:width|height)\s*:\s*\d/);
      }
    }
  });
});
