import { expect, it, vi } from 'vitest';

vi.mock('../i18n', () => ({ lang: 'de', t: (s: string, v: Record<string, unknown> = {}) => s.replace(/\{(\w+)\}/g, (_, k: string) => String(v[k])) }));
const { hears, may, more, offerFor, pluginLine, reaches, shownValue, sourcePlace, typed } = await import('./plugin-rules');

const field = { key: 'address', label: 'Address', labelDe: 'Adresse', kind: 'url' as const, required: true };
const asks = { events: ['playback_stop', 'something_new'], hosts: ['setting:address', 'api.example.com'], rights: ['played', 'something_new'], settings: [field] };

it('names everything a plugin asks for, also what this page does not know', () => {
  expect(hears(asks)).toBe('Wiedergabe endet, something_new');
  expect(reaches(asks)).toBe('was unter „Adresse“ steht, api.example.com');
  expect(may(asks)).toBe('Als gesehen markieren, something_new');
  expect([reaches({ ...asks, hosts: [] }), may({ ...asks, rights: [] })]).toEqual(['Nichts', 'Nichts']);
});
it('says first why it was switched off, then what is missing', () => {
  expect(pluginLine({ stopped: 'time', incomplete: true, version: '1.0' })).toBe('Rechnet zu lange');
  expect(pluginLine({ stopped: null, incomplete: true, version: '1.0' })).toBe('Einstellungen fehlen');
  expect(pluginLine({ stopped: null, incomplete: false, version: '1.0' })).toBe('1.0');
});
it('never shows a secret', () => {
  expect(shownValue({ ...field, kind: 'secret', set: true, value: null, shown: '' })).toBe('••••');
  expect(shownValue({ ...field, set: true, value: null, shown: 'http://nas:8123' })).toBe('nas:8123');
});
it('sends a number as a number and an empty field as nothing', () => {
  expect(typed({ ...field, kind: 'number' }, ' 1,5 ')).toBe(1.5);
  expect(typed({ ...field, kind: 'number' }, 'x')).toBeUndefined();
  expect(typed(field, '  ')).toBeNull();
});
it('names what an update asks for on top', () => {
  const c = { ...asks, replaces: { more: { events: [], hosts: ['setting:address'], rights: ['played'], settings: [field] } } } as unknown as Parameters<typeof more>[0];
  expect(more(c)).toBe('was unter „Adresse“ steht, Als gesehen markieren, Einstellungen: Adresse');
  expect(more({ ...c, replaces: null })).toBe('');
});
it('takes an update from the source of the plugin alone', () => {
  const of = (id: string, version: string) => ({ id, plugins: [{ id: 'one', version, state: 'update' }] });
  const all = [of('a', '9.0'), of('b', '1.1')] as unknown as Parameters<typeof offerFor>[1];
  const offer = offerFor({ id: 'one', source: { id: 'b', name: 'B' } }, all);
  expect(pluginLine({ stopped: null, incomplete: false, version: '1.0' }, offer)).toBe('Update auf 1.1');
});
it('says where a source really is', () => {
  expect(sourcePlace('https://raw.githubusercontent.com/kim/things/HEAD/plugins/index.json')).toBe('github.com/kim/things');
  expect(sourcePlace('https://raw.githubusercontent.com/kim/things/other/plugins/index.json')).toBe('github.com/kim/things/other/plugins/index.json');
  expect(sourcePlace('https://example.com/p/index.json')).toBe('example.com/p/index.json');
});
