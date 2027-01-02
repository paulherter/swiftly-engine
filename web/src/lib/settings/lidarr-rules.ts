// Lidarr in the settings: what a first save takes, what may be chosen, and the whole body a save needs.
import type { KeptCharts, LidarrInput, LidarrProbe, LidarrView } from '../api/admin';
import { t } from '../i18n';

/** What is taken without asking; `null`: Lidarr has no folder yet. Its profile "None" lets no album through, so it comes last. */
export function firstLists(p: LidarrProbe): Pick<LidarrInput, 'qualityProfileId' | 'metadataProfileId' | 'rootFolder'> | null {
  const quality = p.qualityProfiles[0];
  const meta = p.metadataProfiles.find((x) => x.name.toLowerCase() !== 'none') ?? p.metadataProfiles[0];
  const root = p.rootFolders[0];
  return quality && meta && root ? { qualityProfileId: quality.id, metadataProfileId: meta.id, rootFolder: root.path } : null;
}
/** The server replaces the whole connection. Without `apiKey` the saved key stays; what it shows of the key is no key. */
export function lidarrBody(x: LidarrView): LidarrInput {
  return { url: x.url, qualityProfileId: x.qualityProfileId, metadataProfileId: x.metadataProfileId, rootFolder: x.rootFolder, monitor: x.monitor, monitorNewItems: x.monitorNewItems, enabled: x.enabled, ...(x.tagRequests === undefined ? {} : { tagRequests: x.tagRequests }) };
}
type Named = { id: number; name: string }[];
/** One of the list; a saved one Lidarr no longer has stays visible. */
export function oneOf(list: Named | undefined, saved: number): [number, string][] {
  const all = (list ?? []).map((x): [number, string] => [x.id, x.name]);
  return all.some(([id]) => id === saved) ? all : [...all, [saved, list ? t('Gibt es dort nicht mehr') : '']];
}
export function oneFolder(list: LidarrProbe['rootFolders'] | undefined, saved: string): [string, string][] {
  return [...new Set([...(list ?? []).map((x) => x.path), saved])].map((p) => [p, p]);
}
export const MONITOR = (): [string, string][] => [['all', t('Alle Alben')], ['future', t('Nur neue Alben')], ['missing', t('Nur fehlende Alben')], ['none', t('Nichts')]];
export const MONITOR_NEW = (): [string, string][] => [['all', t('Alle')], ['new', t('Nur neue')], ['none', t('Keine')]];
/** What the charts brought so far, and why nothing more comes: "12 geholt · Zu wenig freier Speicher." */
export function chartsLine(x: KeptCharts): string | undefined {
  return (x.range && [x.brought ? t('{n} geholt', { n: x.brought }) : '', x.note ? t(x.note) : ''].filter(Boolean).join(' · ')) || undefined;
}
