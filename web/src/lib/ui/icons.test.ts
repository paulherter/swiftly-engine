import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import map from './icon-map.generated.json';
import { lucideIcons } from './lucide-registry';

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((f) => {
    const p = join(dir, f);
    return statSync(p).isDirectory() ? files(p) : p.endsWith('.svelte') || p.endsWith('.ts') ? [p] : [];
  });
}
const src = files('src').filter((f) => !f.includes('.test.') && !f.includes('routes/play') && !f.includes('lib/player') && !f.endsWith('lucide-registry.ts'));
const text = src.map((f) => readFileSync(f, 'utf8')).join('\n');
const names = [...text.matchAll(/<Icon\s[^>]*?name="([a-z0-9.-]+)"/g), ...text.matchAll(/\bicon="([a-z0-9.-]+)"/g)].map((m) => m[1]);
const direct = [...text.matchAll(/lucide="([a-z0-9-]+)"/g)].map((m) => m[1]);
const sf = map.sf as Record<string, string>;
const icons = map.icons as Record<string, { lucide?: string; draw?: string }>;

describe('Icon names used in src', () => {
  it('exist in the Player icon map', () => {
    for (const n of names) expect(icons[sf[n] ?? n], n).toBeTruthy();
  });
  it('have their Lucide component in the registry', () => {
    for (const n of names) {
      const e = icons[sf[n] ?? n];
      if (e?.lucide) expect(lucideIcons[e.lucide], `${n} -> ${e.lucide}`).toBeTruthy();
    }
    for (const l of direct) expect(lucideIcons[l], l).toBeTruthy();
  });
  it('stroke classes follow the app (1.9 / 2.05 / 1.75)', () => {
    expect(map.strokes).toEqual({ light: 1.75, regular: 1.9, small: 2.05 });
  });
});
