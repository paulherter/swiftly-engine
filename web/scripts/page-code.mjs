// Which files the first page needs beside the frame, read from the finished build: the boot script asks for them while the frame still
// loads. Without it the browser hears of them only once the frame runs, one round trip later.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join, posix } from 'node:path';

/** The pages people open first, by the start of the address behind `#`. The longest fitting one counts. */
const PAGES = { '/': '/', '/item/': '/item/[id]', '/library/': '/library/[kind]', '/music': '/music' };

/** These files and every one they import at once, however deep: the build does not name all of them. */
export function withImports(immutable, files) {
  const all = new Set(files);
  for (const f of all) {
    if (!f.endsWith('.js') || !existsSync(join(immutable, f))) continue;
    for (const [, to] of readFileSync(join(immutable, f), 'utf8').matchAll(/(?:from|import)\s*["'`](\.{1,2}\/[^"'`]+\.js)["'`]/g)) all.add(posix.normalize(posix.join(posix.dirname(f), to)));
  }
  return all;
}

/** @param {string} immutable the folder `_app/immutable` @param {string[]} early what `index.html` asks for itself @returns {{ pages: Record<string, string[]>, font: string }} */
export function pageCode(immutable, early) {
  const entry = readdirSync(join(immutable, 'entry')).find((f) => /^app\..*\.js$/.test(f));
  const app = readFileSync(join(immutable, 'entry', entry ?? ''), 'utf8');
  const list = /m\.f\s*=\s*\[([^\]]*)\]/.exec(app)?.[1];
  if (!list) throw new Error('page-code: the list of files in the entry has a new shape');
  const files = [...list.matchAll(/["'`]([^"'`]+)["'`]/g)].map((m) => posix.normalize(`entry/${m[1]}`));
  /** node number -> its own file and what it needs */
  const nodes = new Map([...app.matchAll(/import\(["'`]\.\.\/(nodes\/(\d+)\.[^"'`]+)["'`]\)\s*,\s*__vite__mapDeps\(\[([\d,]*)\]/g)].map((m) => [m[2], [m[1], ...m[3].split(',').filter(Boolean).map((i) => files[Number(i)])]]));
  const frame = withImports(immutable, early);
  const pages = {};
  for (const [start, route] of Object.entries(PAGES)) {
    const at = app.indexOf(`"${route}":[`);
    const own = /^"[^"]*":\[~?(\d+)(?:,\[([\d,]*)\])?/.exec(app.slice(at));
    if (at < 0 || !own) throw new Error(`page-code: no page ${route} in the entry`);
    // The router loads the page for errors (1) together with the frame, too.
    const need = ['1', own[1], ...(own[2] ?? '').split(',').filter(Boolean)].flatMap((n) => {
      const got = nodes.get(n);
      if (!got) throw new Error(`page-code: no code for page ${route} (${n})`);
      return got;
    });
    pages[start] = [...withImports(immutable, need)].filter((f) => !frame.has(f));
    const lost = pages[start].filter((f) => !existsSync(join(immutable, f)));
    if (lost.length) throw new Error(`page-code: not in the build: ${lost.join(' ')}`);
  }
  const font = readdirSync(join(immutable, 'assets')).find((f) => /^onest-latin-wght-normal\..*\.woff2$/.test(f));
  if (!font) throw new Error('page-code: the typeface is gone');
  return { pages, font: `assets/${font}`, more: [...frame].filter((f) => !early.includes(f)) };
}

/** The part of the boot script that asks for them. `u` makes an address of a path. `crossOrigin` as the frame has it when it puts the style sheet in, else the browser loads it twice. */
export const askFor = (pages) =>
  `const code=${JSON.stringify(pages)};const at=location.hash.slice(1).split('?')[0]||'/';const first=Object.keys(code).filter((k)=>at===k||k.length>1&&k.endsWith('/')&&at.startsWith(k)).sort((a,b)=>b.length-a.length)[0];for(const f of code[first]??[]){const l=document.createElement('link');l.rel=f.endsWith('.css')?'preload':'modulepreload';if(f.endsWith('.css'))l.as='style';l.crossOrigin='';l.href=u('_app/immutable/'+f);document.head.append(l);}`;
