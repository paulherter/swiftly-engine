import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { en, t } from './index';
import { taskTextEn } from './tasks';

// Vite reads the sources; a German text without its English line would show up German on an English page.
const sources = import.meta.glob(['../../**/*.{svelte,ts}', '!../../**/*.test.ts'], { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

describe('t', () => {
  it('fills variables', () => expect(t('Noch {time}', { time: '6 Min.' })).toMatch(/6 Min\./));
  it('has an English line for every text the pages name', () => {
    // The first argument of t( … ): one text, or several behind a condition.
    const texts = Object.values(sources).flatMap((s) => [...s.matchAll(/\b(?:t|tr)\(((?:[^'"(),]|(['"])(?:\\.|(?!\2).)*\2)*)/g)]).flatMap((m) => [...m[1]!.replace(/[!=]==? *(['"]).*?\1/g, '').matchAll(/(['"])((?:\\.|(?!\1).)*)\1/g)]).map((m) => m[2]!.replace(/\\(.)/g, '$1'));
    const missing = texts.filter((k) => !(k in en));
    expect(Object.keys(sources).length).toBeGreaterThan(100);
    expect([...new Set(missing)]).toEqual([]);
  });
  it('has an English name for every task the server registers', () => {
    const dir = new URL('../../../../crates/engine-server/src/', import.meta.url);
    const rust = readdirSync(dir).filter((f) => f.endsWith('.rs')).map((f) => readFileSync(new URL(f, dir), 'utf8')).join('\n');
    const keys = [...rust.matchAll(/\b(?:Def::new|night)\(\s*"([\w-]+)",\s*"/g)].map((m) => m[1]!);
    // One task names its key in a constant.
    for (const [, name] of rust.matchAll(/\bDef::new\(\s*([A-Z_]+),/g)) keys.push(new RegExp(`const ${name}: &str = "([\\w-]+)"`).exec(rust)![1]!);
    expect(keys.length).toBeGreaterThan(9);
    expect(keys.filter((k) => !(k in taskTextEn))).toEqual([]);
  });
  it('passes unknown keys through', () => expect(t('Kein Schlüssel der Tabelle')).toBe('Kein Schlüssel der Tabelle'));
});
