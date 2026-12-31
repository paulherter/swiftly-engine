// The plugins: what one asks for and how it is, in words.
import type { Plugin, PluginCheck, PluginField, PluginOffer, PluginSetting, PluginSource, PluginState, PluginStop } from '../api/plugins';
import { lang, t } from '../i18n';
import { eventNames } from './webhook-rules';

type Asks = Pick<PluginCheck, 'events' | 'hosts' | 'rights'> & { settings: PluginField[] };

export const about = (x: { about: string; aboutDe?: string | null }): string => (lang === 'de' && x.aboutDe) || x.about;

export const fieldName = (f: PluginField): string => (lang === 'de' && f.labelDe) || f.label;

/** What it hears about. A word this page does not know stands as it is: nobody should say yes to less than there is. */
export const hears = (x: Asks): string => x.events.map((e) => eventNames().find(([k]) => k === e)?.[1] ?? e).join(', ');

/** Where it connects to: the name, or which setting holds the address. */
export function reaches(x: Asks): string {
  const one = (h: string) => {
    const f = h.startsWith('setting:') && x.settings.find((s) => s.key === h.slice(8));
    return f ? t('was unter „{name}“ steht', { name: fieldName(f) }) : h;
  };
  return x.hosts.map(one).join(', ') || t('Nichts');
}

export function may(x: Asks): string {
  const names: Record<string, string> = { played: t('Als gesehen markieren'), tags: t('Schlagwörter ändern'), collections: t('Sammlungen ändern'), notify: t('Mitteilungen senden') };
  return x.rights.map((r) => names[r] ?? r).join(', ') || t('Nichts');
}

/** What it wants to be told: the names of its settings. */
export const asksFor = (all: PluginField[]): string => all.map(fieldName).join(', ') || t('Nichts');

/** What an update asks for that the version before did not. */
export function more(c: PluginCheck): string {
  const m = c.replaces?.more;
  if (!m) return '';
  const x = { ...m, settings: c.settings };
  return [m.events.length ? hears(x) : '', m.hosts.length ? reaches(x) : '', m.rights.length ? may(x) : '', m.settings.length ? t('Einstellungen: {names}', { names: asksFor(m.settings) }) : ''].filter(Boolean).join(', ');
}

/** Why a plugin of a source can not be installed; empty: it can, or it is there. */
export function stateWhy(s: PluginState): string {
  switch (s) {
    case 'too_new':
      return t('Braucht eine neuere Version von Swiftly Engine');
    case 'changed':
      return t('Die Datei passt nicht zu dieser Version');
    case 'elsewhere':
      return t('Schon aus einer anderen Quelle installiert');
    case 'invalid':
      return t('Kein gültiges Plugin');
    default:
      return '';
  }
}

/** Where a source is. Its name is its own choice, so the address stands beside it. */
export function sourcePlace(address: string): string {
  const git = /^https:\/\/raw\.githubusercontent\.com\/([^/]+\/[^/]+)\//.exec(address);
  if (!git) return address.replace(/^https:\/\//, '');
  const rest = address.slice(git[0].length);
  // Another branch, commit or file is another source.
  return rest === 'HEAD/plugins/index.json' ? `github.com/${git[1]}` : `github.com/${git[1]}/${rest}`;
}

/** What the source of an installed plugin offers for it. */
export const offerFor = (x: Pick<Plugin, 'id' | 'source'>, all: PluginSource[]): PluginOffer | undefined => all.find((s) => s.id === x.source.id)?.plugins.find((p) => p.id === x.id);

/** Why the server switched it off. */
export function stopWhy(s: PluginStop | null): string {
  switch (s) {
    case null:
      return '';
    case 'file':
      return t('Die Datei fehlt oder wurde geändert');
    case 'load':
      return t('Startet nicht');
    case 'crash':
      return t('Abgestürzt');
    case 'time':
      return t('Rechnet zu lange');
    case 'memory':
      return t('Braucht zu viel Speicher');
    case 'folder':
      return t('In den Plugin-Ordner lässt sich nicht schreiben');
    case 'server':
      return t('Der Server ist dabei abgestürzt');
    case 'calls':
      return t('Fragt den Server zu oft');
    default:
      return t('Meldet Fehler');
  }
}

/** The small line of a plugin in the list. */
export const pluginLine = (x: Pick<Plugin, 'stopped' | 'incomplete' | 'version'>, offer?: PluginOffer): string => stopWhy(x.stopped) || (x.incomplete ? t('Einstellungen fehlen') : offer?.state === 'update' ? t('Update auf {version}', { version: offer.version }) : x.version);

export function shownValue(s: PluginSetting): string {
  if (s.kind === 'url') return s.shown?.replace(/^https?:\/\//, '') ?? '';
  if (s.kind === 'secret') return s.set ? '••••' : '';
  return s.value === null ? '' : String(s.value);
}

/** What was typed, as the server takes it; undefined: no number. */
export function typed(s: PluginField, text: string): string | number | null | undefined {
  const v = text.trim();
  if (!v) return null;
  if (s.kind !== 'number') return v;
  const n = Number(v.replace(',', '.'));
  return Number.isFinite(n) ? n : undefined;
}
