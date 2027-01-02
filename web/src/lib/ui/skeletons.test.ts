import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

// Every page that loads data shows a skeleton while it waits (StateView with a skeleton snippet). Pages with their own
// loading look are listed with the reason.
const OWN = new Set(['claim', 'connect', 'login', 'setup', 'play/[id]', 'admin/[...rest]', 'settings/system/move/[from]', 'settings/[...rest]', 'settings/libraries']);
function pages(dir: string): string[] {
  return readdirSync(dir).flatMap((f) => {
    const p = join(dir, f);
    return statSync(p).isDirectory() ? pages(p) : f === '+page.svelte' ? [p] : [];
  });
}
describe('skeletons', () => {
  it('every data page has a skeleton state', () => {
    for (const f of pages('src/routes')) {
      const name = f.replace('src/routes/', '').replace('/+page.svelte', '');
      if (name === '+page.svelte' ? false : OWN.has(name)) continue;
      const s = readFileSync(f, 'utf8');
      if (!/v1\./.test(s)) continue;
      // A library page leaves its loading look to the shared shelf, which has to have one itself.
      if (/<Shelf\b/.test(s)) {
        expect(readFileSync('src/lib/ui/Shelf.svelte', 'utf8')).toMatch(/#snippet skeleton\(\)/);
        continue;
      }
      // The settings leave it to the shared <Wait>.
      if (/<Wait\b/.test(s)) {
        expect(readFileSync('src/lib/settings/Wait.svelte', 'utf8')).toMatch(/kind === 'loading'[\s\S]*s-sk/);
        continue;
      }
      // The music pages with a head leave it to their shared frame, which draws the head and its rows while it waits.
      if (/<Page\b/.test(s)) {
        expect(readFileSync('src/lib/ui/music/Page.svelte', 'utf8')).toMatch(/kind === 'loading'\}\{#if artist\}<ArtistDetail wait \/>\{:else\}<Detail wait \/>\{\/if\}/);
        for (const frame of ['ArtistDetail', 'Detail']) expect(readFileSync(`src/lib/ui/music/${frame}.svelte`, 'utf8')).toMatch(/#if wait\}[\s\S]*s-sk/);
        continue;
      }
      expect(s, `${f} needs <StateView> with {#snippet skeleton()}`).toMatch(/#snippet skeleton\(\)/);
    }
  });
});
