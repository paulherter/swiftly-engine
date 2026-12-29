import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, it } from 'vitest';

// Glass is one material with one home. The bar's veil and the film player are the only other places that blur what is behind them.
const root = fileURLToPath(new URL('../../', import.meta.url));
const files = (d: string): string[] => readdirSync(d).flatMap((f) => (statSync(join(d, f)).isDirectory() ? files(join(d, f)) : [join(d, f)]));

it('blurs only in the shared parts, the bar and the player', () => {
  const found = files(root)
    .filter((f) => /\.(css|svelte)$/.test(f) && readFileSync(f, 'utf8').includes('backdrop-filter'))
    .map((f) => f.slice(root.length))
    .filter((f) => !f.startsWith('lib/player/'))
    .sort();
  expect(found).toEqual(['lib/parts/parts.css', 'lib/ui/Topbar.svelte']);
});
