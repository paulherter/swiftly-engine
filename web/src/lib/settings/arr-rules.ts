// Radarr and Sonarr in the settings: what a row says, what may be chosen, and the whole body a save needs.
import type { ArrInput, ArrProbe, ArrService } from '../api/admin';
import { t } from '../i18n';

export const appName = (k: ArrService['kind']): string => (k === 'radarr' ? 'Radarr' : 'Sonarr');
export const bare = (url: string): string => url.replace(/^https?:\/\//, '').replace(/\/$/, '');
export const roleWord = (x: Pick<ArrService, 'is4k' | 'isDefault'>): string => (x.is4k ? '4K' : x.isDefault ? t('Standard') : '');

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
