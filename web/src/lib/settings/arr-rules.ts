// Radarr and Sonarr in the settings: what a row says, what may be chosen, and the whole body a save needs.
import type { ArrInput, ArrProbe, ArrService } from '../api/admin';
import { t } from '../i18n';

export const appName = (k: ArrService['kind']): string => (k === 'radarr' ? 'Radarr' : 'Sonarr');
export const bare = (url: string): string => url.replace(/^https?:\/\//, '').replace(/\/$/, '');
export const roleWord = (x: Pick<ArrService, 'is4k' | 'isDefault'>): string => (x.is4k ? '4K' : x.isDefault ? t('Standard') : '');

/** What a connection is used for. One for 4K takes nothing else; `asked` = only where somebody picks it while approving. */
export type Use = 'normal' | '4k' | 'asked';
export const USES: Record<Use, Pick<ArrService, 'is4k' | 'isDefault'>> = { normal: { is4k: false, isDefault: true }, '4k': { is4k: true, isDefault: true }, asked: { is4k: false, isDefault: false } };
/** Without a default among the others of its kind it gets the normal ones, whatever it says. */
export function useOf(x: ArrService, all: ArrService[]): Use {
  const other = all.some((y) => y.id !== x.id && y.kind === x.kind && !y.is4k && y.isDefault);
  return x.is4k ? '4k' : x.isDefault || !other ? 'normal' : 'asked';
}
export function useChoices(x: ArrService, all: ArrService[]): [Use, string][] {
  const more = all.some((y) => y.id !== x.id && y.kind === x.kind && !y.is4k);
  return [['normal', t('Normale Anfragen')], ['4k', t('4K-Anfragen')], ...(more ? [['asked', t('Nur wenn ausgewählt')] as [Use, string]] : [])];
}

/** The server replaces the whole connection: everything it has goes along, with the change on top. Without `apiKey` the saved key stays. */
export function bodyOf(x: ArrService, patch: Partial<ArrInput> = {}): ArrInput {
  return {
    kind: x.kind,
    name: x.name,
    url: x.url,
    is4k: x.is4k,
    isDefault: x.isDefault,
    profileId: x.profileId ?? null,
    rootFolder: x.rootFolder ?? null,
    tags: x.tags ?? [],
    seriesType: x.seriesType ?? null,
    minimumAvailability: x.minimumAvailability ?? null,
    languageProfileId: x.languageProfileId ?? null,
    animeProfileId: x.animeProfileId ?? null,
    animeRootFolder: x.animeRootFolder ?? null,
    animeLanguageProfileId: x.animeLanguageProfileId ?? null,
    animeTags: x.animeTags ?? [],
    monitorNewSeasons: x.monitorNewSeasons ?? true,
    seasonFolder: x.seasonFolder ?? true,
    tagRequests: x.tagRequests ?? false,
    ...(x.animeSeriesType ? { animeSeriesType: x.animeSeriesType } : {}),
    ...patch
  };
}

type Named = { id: number; name: string }[];
/** What a row offers: nothing chosen first (`none`), then the list; a saved one the service no longer has stays visible. */
export function idChoices(list: Named | undefined, saved: number | null | undefined, none: string): [number | null, string][] {
  const all = (list ?? []).map((x): [number, string] => [x.id, x.name]);
  if (saved != null && !all.some(([id]) => id === saved)) all.push([saved, list ? t('Gibt es dort nicht mehr') : '']);
  return [[null, none], ...all];
}
/** The same with the first one in place of "nothing chosen": that is what the server takes. Before the list is there, `wait` stands for it. */
export function firstOr<V>(list: V[] | undefined, saved: V | null | undefined): V | null {
  return saved ?? list?.[0] ?? null;
}
export const known = <V>(all: [V | null, string][], ready: boolean): [V | null, string][] => (ready && all.length > 1 ? all.slice(1) : all);
export function folderChoices(list: ArrProbe['rootFolders'] | undefined, saved: string | null | undefined, none: string): [string | null, string][] {
  const all = (list ?? []).map((x) => x.path);
  if (saved != null && !all.includes(saved)) all.push(saved);
  return [[null, none], ...all.map((p): [string, string] => [p, p])];
}
/** The names of the chosen ones; how many where the names are not known. */
export function namesOf<V>(list: [V, string][], chosen: V[]): string {
  if (!chosen.length) return t('Keine');
  const names = list.filter(([v]) => chosen.includes(v)).map(([, name]) => name);
  return names.length === chosen.length ? names.join(', ') : String(chosen.length);
}
export const tagRows = (p: ArrProbe | null): [number, string][] => (p?.tags ?? []).map((x) => [x.id, x.name]);

/** What goes another way for anime: nothing, the profile or how many of the four. */
export function animeNote(x: ArrService, lists: ArrProbe | null): string {
  const own = [x.animeProfileId, x.animeLanguageProfileId, x.animeRootFolder, x.animeTags?.length || null].filter((v) => v != null).length;
  const profile = lists?.profiles.find((p) => p.id === x.animeProfileId)?.name;
  return own === 0 ? t('Wie oben') : own === 1 && profile ? profile : t('Eigenes');
}
/** The values behind "Genauer einstellen" that are set; null = automatic. */
export const arrDetails = (x: ArrService): (boolean | null)[] => [(x.seasonFolder ?? true) ? null : false];
