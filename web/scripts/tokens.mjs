// design/tokens.json -> src/lib/tokens.generated.css (CSS custom properties). Do not edit the output.
import { readFileSync, writeFileSync } from 'node:fs';
const { step, ...t } = JSON.parse(readFileSync(new URL('../../design/tokens.json', import.meta.url), 'utf8'));
const lines = [];
const walk = (o, path) => {
  for (const [k, v] of Object.entries(o)) {
    if (typeof v === 'string') lines.push(`  --${[...path, k].join('-')}: ${v};`);
    else walk(v, [...path, k]);
  }
};
walk(t, []);

// The steps of the new interface: one number in points, two sizes on the screen.
const { wide, phone, below } = step.scale;
const px = (n, f) => `${+(n * f).toFixed(2)}px`;
const both = [
  ...step.points.map((n) => [`p-${n}`, n]),
  ...Object.entries(step.radius).map(([k, v]) => [`r-${k}`, v]),
  ...Object.entries(step.height).map(([k, v]) => [`h-${k}`, v]),
  ...Object.entries(step.page).map(([k, v]) => [`page-${k}`, v])
];
const at = (i, f) => both.map(([k, v]) => `  --${k}: ${px(Array.isArray(v) ? v[i] : v, f)};`);
const alpha = Object.entries(step.alpha).flatMap(([k, [rgb, list]]) => list.map((a) => `  --${k}-${String(a).replace('.', '-')}: rgba(${rgb},${+(a / 100).toFixed(3)});`));
const css = `/* Generated from design/tokens.json by scripts/tokens.mjs. Do not edit. */
:root {
${[...lines, ...alpha, ...at(0, wide)].join('\n')}
  color-scheme: dark;
}

@media (max-width: ${below - 1}px) {
  :root {
${at(1, phone).map((l) => '  ' + l).join('\n')}
  }
}

/* What covers a wide window whole stands in full size; the window of the settings (.s-win) has the size of the rest, as in the Mac app. */
@media (min-width: ${below}px) {
  .s-full:not(.s-win) {
${at(0, 1).map((l) => '  ' + l).join('\n')}
  }
}
`;
writeFileSync(new URL('../src/lib/tokens.generated.css', import.meta.url), css);
// Icon roles as numbers for the Icon component (the stroke rule needs the size).
const roles = Object.fromEntries(Object.entries(t['icon-size']).map(([k, v]) => [k, parseInt(v, 10)]));
writeFileSync(new URL('../src/lib/ui/icon-roles.generated.json', import.meta.url), JSON.stringify(roles, null, 2) + '\n');
