import { expect, it, vi } from 'vitest';

vi.mock('$app/paths', () => ({ resolve: (p: string) => p }));
const { forgetPerson } = await import('./leave');

const box = (o: Record<string, string>) => {
  const m = new Map(Object.entries(o));
  return { m, key: (i: number) => [...m.keys()][i] ?? null, removeItem: (k: string) => void m.delete(k), get length() { return m.size; } };
};

it('forgets what belongs to the person and keeps what belongs to the device', () => {
  const local = box({ 'swiftly-recent-searches': '["x"]', 'swiftly-device': 'd', 'swiftly-lang': 'de' });
  const tab = box({ 'swiftly.qc': '1', 'swiftly-music': '1', 'swiftly-a': '1', other: '1' });
  forgetPerson(local, tab);
  expect([...local.m.keys()]).toEqual(['swiftly-device', 'swiftly-lang']);
  expect([...tab.m.keys()]).toEqual(['other']);
});

it('a browser without storage is no error', () => expect(() => forgetPerson(null, null)).not.toThrow());
