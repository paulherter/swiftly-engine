import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { deviceId } from './core';

// A NAS reached over plain http is not a secure context: crypto.randomUUID is missing there.
describe('deviceId on plain http', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('works without crypto.randomUUID and without localStorage', () => {
    vi.stubGlobal('crypto', { getRandomValues: globalThis.crypto.getRandomValues.bind(globalThis.crypto) });
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('blocked');
      },
    });
    const a = deviceId();
    expect(a).toMatch(/^[0-9a-f]{32}$/);
    expect(deviceId()).toBe(a);
  });

  it('no web source calls crypto.randomUUID', () => {
    const walk = (d: string): string[] =>
      readdirSync(d).flatMap((n) => {
        const p = join(d, n);
        return statSync(p).isDirectory() ? walk(p) : /\.(ts|svelte)$/.test(n) && !n.endsWith('.test.ts') ? [p] : [];
      });
    const hits = walk(join(__dirname, '..', '..')).filter((f) => readFileSync(f, 'utf8').includes('randomUUID('));
    expect(hits).toEqual([]);
  });
});
