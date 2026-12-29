import { expect, test } from 'vitest';
import { isPath, shorter } from './path';

test('what is cut at its start: folders, and nothing else', () => {
  for (const s of ['/media/filme', 'C:\\Filme', 'D:/Filme', '\\\\nas\\filme', 'Standard (/media/filme)']) expect(isPath(s), s).toBe(true);
  for (const s of [undefined, '', '/', 'HD-1080p', 'WEB-DL / Bluray', 'Standard (HD-1080p)', '3 / 10', 'https://tv.example/a']) expect(isPath(s), String(s)).toBe(false);
});

test('a path loses its first folders and never the last one', () => {
  const steps = (s: string | null) => { const l = []; while ((s = shorter(s!))) l.push(s); return l; };
  expect(steps('/media/a b/filme')).toEqual(['…/a b/filme', '…/filme']);
  expect(steps('C:\\Medien\\Filme')).toEqual(['…\\Medien\\Filme', '…\\Filme']);
  expect(steps('\\\\nas\\filme')).toEqual(['…\\filme']);
  expect(steps('Standard (/media/filme)')).toEqual(['Standard (…/filme)']);
  expect(steps('/filme')).toEqual([]);
  expect(steps('/media/filme/')).toEqual(['…/filme/']);
});
