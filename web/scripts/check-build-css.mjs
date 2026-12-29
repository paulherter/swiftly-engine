// After a build: a property that stands there only with the -webkit- prefix does nothing in Chrome and Firefox. The minifier (Lightning
// CSS) drops the plain one when both have a var() and the prefixed one comes last; the dev server and the browser tests never see that.
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const root = process.argv[2] ?? 'build';
const lost = [];
let seen = 0;
for (const f of readdirSync(root, { recursive: true }).map(String).filter((f) => f.endsWith('.css')))
  for (const [, rule, body] of readFileSync(join(root, f), 'utf8').matchAll(/([^{}]*)\{([^{}]*)\}/g))
    for (const [, name] of body.matchAll(/(?:^|;)-webkit-(backdrop-filter|mask(?:-image)?|user-select):/g)) {
      seen++;
      if (!new RegExp(`(?:^|;)${name}:`).test(body)) lost.push(`${f}: ${rule.trim().slice(0, 90)} has only -webkit-${name}`);
    }
if (!seen) lost.push(`no blur found in ${root}: nothing was checked`);
if (lost.length) {
  console.error(lost.join('\n') + '\nWrite the -webkit- line first and the plain one after it.');
  process.exit(1);
}
console.log(`css: ${seen} prefixed properties, each with its plain one`);
