// Takes a page of the web interface at window and phone width, without opening a window.
//
//   node scripts/contribute/pictures.mjs settings/libraries before
//   node scripts/contribute/pictures.mjs settings/libraries after
//   node scripts/contribute/pictures.mjs settings/libraries long --answer admin/libraries=long.json --locale de-DE
//
// Needs the test server and `npm run dev` (see .agents/skills/build-and-run/SKILL.md), and once, in web/:
//   npx playwright install chromium-headless-shell
// --answer PATH=FILE   the page gets this JSON file instead of the server's answer to /swiftly/v1/PATH
// --locale en-US       the language of the browser
// --click TEXT        clicks the thing with this text first, for example to open a menu
// --size 640x400       one size of your own instead of the two
// The pictures are in target/dev/pictures, which git ignores.
import { mkdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const root = join(import.meta.dirname, '../..');
const words = [];
const answers = [];
const clicks = [];
let locale = 'en-US';
let sizes = [['wide', 1280, 800], ['phone', 390, 844]];
const args = process.argv.slice(2);
while (args.length) {
  const a = args.shift();
  if (a === '--answer') {
    const [path, file] = (args.shift() ?? '').split('=');
    answers.push([path, readFileSync(file, 'utf8')]);
  } else if (a === '--locale') locale = args.shift();
  else if (a === '--click') clicks.push(args.shift());
  else if (a === '--size') sizes = [args.shift()].map((s) => [s, ...s.split('x').map(Number)]);
  else words.push(a);
}
const [page = '', name = 'page'] = words;
const address = 'http://localhost:5173';

let chromium;
try {
  ({ chromium } = createRequire(join(root, 'web/package.json'))('@playwright/test'));
} catch {
  console.error('Playwright is missing: run `npm ci` in web/ first.');
  process.exit(2);
}
let browser;
try {
  browser = await chromium.launch();
} catch {
  console.error('The browser is missing: run `npx playwright install chromium-headless-shell` in web/ once.');
  process.exit(2);
}

const folder = join(root, 'target/dev/pictures');
mkdirSync(folder, { recursive: true });
let failed = false;
for (const [label, width, height] of sizes) {
  const phone = width < 760;
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, locale, hasTouch: phone, isMobile: phone });
  const tab = await context.newPage();
  tab.setDefaultTimeout(20000);
  tab.on('pageerror', (e) => { failed = true; console.error(`error in the page: ${e.message}`); });
  for (const [path, body] of answers) await tab.route(`**/swiftly/v1/${path}`, (r) => r.fulfill({ contentType: 'application/json', body }));
  try {
    await tab.goto(address);
    // The page asks for a name, or shows the people it knows.
    const field = tab.locator('input[autocomplete=username]:not([readonly])');
    const face = tab.getByRole('button', { name: /dev/i }).first();
    await field.or(face).first().waitFor();
    if (await field.isVisible()) await field.fill('dev');
    else await face.click();
    await tab.locator('input[type=password]').fill('only-for-testing');
    await tab.keyboard.press('Enter');
    await tab.locator('input[type=password]').waitFor({ state: 'detached' });
    await tab.goto(`${address}/#/${page}`);
    await tab.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});
    await tab.waitForTimeout(1000);
    for (const text of clicks) {
      const thing = tab.getByText(text, { exact: true }).last();
      await thing.click({ timeout: 5000 }).catch(() => { throw new Error(`nothing to click with the text "${text}"`); });
      await tab.waitForTimeout(600);
    }
    const file = join(folder, `${name}-${label}.png`);
    await tab.screenshot({ path: file });
    const wider = await tab.evaluate(() => document.documentElement.scrollWidth > innerWidth);
    console.log(file + (wider ? '  (the page is wider than the window: something sticks out)' : ''));
  } catch (e) {
    failed = true;
    const hint = e.message.startsWith('nothing to click') ? '' : '\nIs the test server running, and npm run dev in web/?';
    console.error(`${label}: ${e.message.split('\n')[0]}${hint}`);
  }
  await context.close();
}
await browser.close();
process.exit(failed ? 1 : 0);
