// Taking a folder of the server into the libraries: in the wizard and later in the settings.
import { ApiError, v1 } from '../api/client';
import type { FolderKind } from '../api/import';
import { t } from '../i18n';
import { addFolder, addPicked, type Libraries } from './wizard';

export const kindName = (k: FolderKind) => (k === 'movies' ? t('Filme') : k === 'shows' ? t('Serien') : k === 'mixed' ? t('Filme und Serien') : k === 'music' ? t('Musik') : t('Bücher'));

/**
 * The list with the folder in it, or the sentence why not. `picked`: the server itself listed the folder. A typed one is
 * looked at first: a wrong path would otherwise fail only when everything is saved, and nobody knows which one it was.
 */
export async function takeFolder(s: Libraries, path: string, kind: FolderKind, picked: boolean): Promise<Libraries | string> {
  const r = picked ? addPicked(s, path, kind) : addFolder(s, path, kind);
  if (!r.ok) return r.reason === 'duplicate' ? t('Diesen Ordner gibt es schon in der Liste.') : r.reason === 'root' ? t('Dieser Ordner ist nicht freigegeben. Leg ihn unter /media ab.') : t('Gib den ganzen Pfad an, zum Beispiel /media/Filme.');
  if (picked) return r.state;
  try {
    await v1.browse(path.trim());
    return r.state;
  } catch (e) {
    return e instanceof ApiError && e.kind === 'offline' ? t('Server antwortet nicht') : t('Diesen Ordner findet Swiftly nicht, oder es darf ihn nicht lesen. Wähl ihn unten aus.');
  }
}
