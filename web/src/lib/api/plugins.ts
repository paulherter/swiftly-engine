// Plugins (crates/engine-api-swiftly/src/plugins.rs). Administrator only.
import { call } from './core';

export type PluginRight = 'played' | 'tags' | 'collections' | 'notify';
export type PluginStop = 'file' | 'load' | 'crash' | 'time' | 'memory' | 'server' | 'folder' | 'calls' | 'answer';
interface Asks { id: string; name: string; version: string; author: string; about: string; aboutDe?: string | null; events: string[]; /** a name, or `setting:<key>`: the address in that setting */ hosts: string[]; rights: string[] }
/** `url` and `secret` never come back: `set` says that there is one, `shown` the server of an address. */
export interface PluginField { key: string; label: string; labelDe?: string; kind: 'text' | 'number' | 'switch' | 'url' | 'secret'; required: boolean }
export interface PluginSetting extends PluginField { set: boolean; value: string | number | boolean | null; shown: string | null }
export interface Plugin extends Asks {
  settings: PluginSetting[]; sha256: string; size: number; source: { id: string; name: string }; enabled: boolean; stopped: PluginStop | null; incomplete: boolean;
  installedAt: number; updatedAt: number; dropped: number; lastAt: number | null; lastOk: boolean | null; log: { at: number; level: 'info' | 'warn' | 'error'; text: string }[];
}
/** What a file is, before anything is installed. */
export interface PluginCheck extends Asks { ticket: string; sha256: string; size: number; settings: PluginField[]; replaces: { version: string; author: string; same: boolean; /** what the new version asks for on top */ more: Pick<Asks, 'events' | 'hosts' | 'rights'> & { settings: PluginField[] } } | null }
export type PluginState = 'new' | 'installed' | 'update' | 'too_new' | 'changed' | 'elsewhere' | 'invalid';
export interface PluginOffer extends Asks { state: PluginState }
/** `error`: the word for why its list is not there. */
export interface PluginSource { id: string; name: string; address: string; own: boolean; error: string | null; plugins: PluginOffer[] }

export const pluginsApi = {
  list: () => call<{ plugins: Plugin[] }>('GET', '/admin/plugins').then((r) => r.plugins),
  /** Asks the sources, so only when somebody opens a page that needs it. */
  catalog: () => call<{ sources: PluginSource[] }>('GET', '/admin/plugins/catalog').then((r) => r.sources),
  addSource: (address: string) => call<{ id: string; name: string }>('POST', '/admin/plugins/sources', { address }),
  removeSource: (id: string) => call<unknown>('DELETE', `/admin/plugins/sources/${id}`),
  check: (source: string, plugin: string) => call<PluginCheck>('POST', '/admin/plugins/check', { source, plugin }),
  install: (c: Pick<PluginCheck, 'ticket' | 'sha256'>) => call<Plugin>('POST', '/admin/plugins', { ticket: c.ticket, sha256: c.sha256 }),
  patch: (id: string, b: { enabled?: boolean; settings?: Record<string, string | number | boolean | null> }) => call<Plugin>('PATCH', `/admin/plugins/${id}`, b),
  remove: (id: string) => call<unknown>('DELETE', `/admin/plugins/${id}`)
};
