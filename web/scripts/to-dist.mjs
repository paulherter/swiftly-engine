// Copies the static build into crates/engine-web/dist (embedded by the Rust binary) and makes the
// fallback page fit the engine: no inline script (the CSP forbids it) and no root-absolute paths
// (the app lives under /web/, possibly under a proxy prefix).
import { rmSync, cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { askFor, pageCode } from './page-code.mjs';

const dist = new URL('../../crates/engine-web/dist/', import.meta.url);
rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });
cpSync(new URL('../build/', import.meta.url), dist, { recursive: true });

const indexUrl = new URL('index.html', dist);
let html = readFileSync(indexUrl, 'utf8');
const early = [...html.matchAll(/<link[^>]*href="[^"]*_app\/immutable\/([^"]+)"/g)].map((m) => m[1]);
const { pages, font, more } = pageCode(fileURLToPath(new URL('_app/immutable/', dist)), early);
const inline = /<script>([\s\S]*?)<\/script>/.exec(html);
if (inline) {
  const body = inline[1];
  const start = /entry\/(start\.[\w.-]+\.js)/.exec(body)?.[1];
  const app = /entry\/(app\.[\w.-]+\.js)/.exec(body)?.[1];
  const id = /__sveltekit_(\w+)\s*=/.exec(body)?.[1];
  const version = /version:\s*"([^"]*)"/.exec(body)?.[1];
  if (!start || !app || !id || !version) throw new Error('to-dist: the SvelteKit boot script has a new shape');
  const boot = `{const u=(p)=>new URL(p,document.baseURI).href;${askFor(pages)}__sveltekit_${id}={base:new URL('.',location).pathname.slice(0,-1),version:"${version}"};const element=document.currentScript.parentElement;import(u('_app/immutable/entry/${start}')).then(async(kit)=>{kit.init(__sveltekit_${id});const app=await import(u('_app/immutable/entry/${app}'));kit.start(app,element);});}\n`;
  const name = `boot.${createHash('sha256').update(boot).digest('hex').slice(0, 8)}.js`;
  writeFileSync(new URL(`_app/immutable/${name}`, dist), boot);
  html = html.replace(inline[0], `<script src="./_app/immutable/${name}"></script>`);
}
html = html.replace('</title>', `</title>\n    <link rel="preload" href="./_app/immutable/${font}" as="font" type="font/woff2" crossorigin />${more.map((f) => `\n    <link rel="modulepreload" href="./_app/immutable/${f}" />`).join('')}`);
html = html.replace(/(["'(])\/_app\//g, '$1./_app/');
html = html.replace(/(["'(])\/(favicon\.svg|favicon-16\.png|favicon-32\.png|apple-touch-icon\.png|manifest\.webmanifest)/g, '$1./$2');
writeFileSync(indexUrl, html);
