import { expect, it, vi } from 'vitest';

vi.mock('../i18n', () => ({ lang: 'de', t: (s: string, v: Record<string, unknown> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k])) }));
const { eventsLine, webhookWhy, withEvent } = await import('./webhook-rules');

it('switches one event and leaves the others', () => {
  expect(withEvent(['a', 'b'], 'c', true)).toEqual(['a', 'b', 'c']);
  expect(withEvent(['a', 'b'], 'b', true)).toEqual(['a', 'b']);
  expect(withEvent(['a', 'b'], 'a', false)).toEqual(['b']);
});
it('counts them', () => {
  expect(eventsLine({ events: ['a'] })).toBe('1 Ereignis');
  expect(eventsLine({ events: ['a', 'b'] })).toBe('2 Ereignisse');
});
it('says why a message did not arrive, never in the words of the server', () => {
  expect(webhookWhy('answered 404')).toBe('Antwortet mit Fehler 404');
  expect(webhookWhy('answered 302; redirects are not followed')).toBe('Die Adresse leitet weiter. Trag die Zieladresse direkt ein.');
  expect(webhookWhy('timeout after 10 s')).toBe('Antwortet nicht');
  expect(webhookWhy('address refused: private')).toBe('Die Adresse ist nicht erlaubt');
  expect(webhookWhy('something new')).toBe('');
  expect(webhookWhy(null)).toBe('');
});
