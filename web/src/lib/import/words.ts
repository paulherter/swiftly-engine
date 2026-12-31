// The words of the move from an old server: kinds, what happens to a library, and what somebody may see less or more of.
import type { AccessLimit, AccessNote, LibrariesReport, OldLibrary, Progress } from '../api/import';
import { lang, t } from '../i18n';
import { isShelf } from '../state/shelves';

export const num = (x: number) => new Intl.NumberFormat(lang).format(x);
/** Where the move is, in numbers; empty while there are none. */
export function stepLine(p: Progress | null): string {
  if (!p?.total) return '';
  const at = { n: num(Math.min(p.done + 1, p.total)), total: num(p.total) };
  if (p.step === 'titles') return t('{n} von {total} Titeln', { ...at, n: num(p.done) });
  if (p.step === 'collections') return t('Sammlung {n} von {total}', at);
  if (p.step === 'playlists') return t('Playlist {n} von {total}', at);
  return t('Person {n} von {total}', at);
}
export const kindName = (k: string) => (k === 'movie' ? t('Filme') : k === 'series' ? t('Serien') : k === 'season' ? t('Staffeln') : k === 'episode' ? t('Folgen') : k === 'collection' ? t('Sammlungen') : k === 'playlist' ? t('Wiedergabelisten') : k === 'artist' ? t('Künstler|mehrere') : k);
/** What somebody would miss, by the old server's name for it. Everything else it names is its own bookkeeping. */
const missed: Record<string, () => string> = {
  BoxSet: () => t('Sammlungen'), Audio: () => t('Musik'), Book: () => t('Bücher'), AudioBook: () => t('Hörbücher'),
  Photo: () => t('Fotos'), Video: () => t('Videos'), MusicVideo: () => t('Musikvideos')
};
export const skippedLine = (types: Record<string, number>) =>
  Object.entries(types).filter(([k, v]) => v > 0 && k in missed).map(([k, v]) => `${missed[k]()} (${num(v)})`).join(', ');
export const libKind = (k: string) => (k === 'movies' ? t('Filme') : k === 'shows' ? t('Serien') : k === 'mixed' ? t('Filme und Serien') : k === 'music' ? t('Musik') : isShelf(k) ? '' : k === 'books' ? t('Bücher') : k === 'photos' ? t('Fotos') : t('Videos'));
/** Libraries of a kind Swiftly does not show (home videos and photos, books): the report names them, so none goes missing without a word. */
export const leftBehind = (p: LibrariesReport): string[] => p.libraries.filter((l) => l.reason === 'feature_off' || isShelf(l.kind)).map((l) => l.name);
/** What happens to an old library. `without` = the ones the person switched off. */
export const oldLibraryLine = (l: OldLibrary, without: string[]) =>
  without.includes(l.source) || l.reason === 'deselected' || isShelf(l.kind) ? t('kommt nicht mit')
  : l.action === 'create' ? t('wird angelegt')
  : l.action === 'adopt' ? t('wird übernommen')
  : l.action === 'keep' ? t('ist schon da')
  : l.reason === 'folder_missing' ? t('Ordner fehlt')
  : l.reason === 'disabled' ? t('war ausgeschaltet')
  : l.reason === 'feature_off' ? t('kommt nicht mit')
  : l.reason === 'inside' ? t('steckt in {names}', { names: l.with.join(', ') })
  : l.reason === 'overlaps' && l.with.length ? t('überschneidet sich mit {names}', { names: l.with.join(', ') })
  : t('bleibt wie es ist');
const kept = (a: AccessNote, why: string) => `${a.right === 'delete' ? t('Darf hier nichts löschen') : t('Kein Zugriff')}: ${why}`;
/** Why somebody does not get what they had, in one sentence. */
export const access = (a: AccessNote) =>
  a.reason === 'not_here' ? t('Gibt es hier nicht')
  : a.reason === 'same_name' ? t('Diesen Namen gibt es mehrmals. Welche gemeint ist, wissen wir nicht.')
  : a.reason === 'unknown_titles' ? kept(a, t('In {name} liegt etwas, das wir nicht zuordnen können.', { name: a.here ?? '' }))
  : a.reason === 'not_read' ? kept(a, t('{name} ist noch nicht ganz eingelesen. Hol deine Personen danach noch einmal.', { name: a.here ?? '' }))
  : a.reason === 'hidden_folder' ? kept(a, t('Ein Ordner darin war versteckt. Welcher das hier ist, wissen wir nicht.'))
  : a.reason === 'rights_unknown' ? t('Was diese Person früher sehen durfte, wissen wir nicht. Deshalb sieht sie erst mal nichts. Gib ihr die Mediatheken bei Personen frei.')
  : a.reason === 'hidden_titles' ? t('Ein paar Titel können wir nicht zuordnen. Die sieht diese Person nicht, den Rest schon.')
  : a.reason === 'hidden_missing' ? ((a.count ?? 0) === 1 ? t('Ein Titel war für diese Person gesperrt und ist hier nicht zu finden. Kommt er noch dazu, importiere danach noch einmal. Sonst sieht sie ihn vielleicht.') : t('{n} Titel waren für diese Person gesperrt und sind hier nicht zu finden. Kommen sie noch dazu, importiere danach noch einmal. Sonst sieht sie sie vielleicht.', { n: num(a.count ?? 0) }))
  : a.reason === 'not_known' ? ((a.count ?? 0) === 1 ? t('Diese Person sieht einen Titel, den der alte Server nicht kannte. Schau einmal nach, ob er für sie passt.') : t('Diese Person sieht {n} Titel, die der alte Server nicht kannte. Schau einmal durch, ob sie für sie passen.', { n: num(a.count ?? 0) }))
  : a.reason === 'not_listed' ? t('Der alte Server hat aus {library} nicht alle Titel genannt. Importiere noch einmal, sonst sieht diese Person vielleicht mehr als früher.', { library: a.library })
  : a.right === 'delete' ? t('Darf nichts löschen: In {name} liegt mehr als früher.', { name: a.here ?? '' })
  : t('Kein Zugriff: In {name} liegt mehr, als die Person sehen durfte.', { name: a.here ?? '' });
const limit: Record<AccessLimit, () => string> = {
  libraries: () => t('nur einzelne Mediatheken'),
  age: () => t('eine Altersgrenze'),
  unrated: () => t('nichts ohne Altersangabe'),
  tags: () => t('gesperrte Tags'),
  titles: () => t('einzelne Titel versteckt'),
  collections: () => t('einzelne Sammlungen versteckt'),
  hours: () => t('feste Zeiten'),
  delete: () => t('nichts löschen'),
  disabled: () => t('Konto gesperrt'),
  playback: () => t('nichts abspielen'),
  download: () => t('nichts herunterladen'),
  live_tv: () => t('kein Live TV'),
  remote: () => t('nur zu Hause'),
  devices: () => t('nur bestimmte Geräte')
};
export const limitName = (l: AccessLimit): string => limit[l]?.() ?? l;

/** The notes about people in the order they are shown: who sees more, what may still come, what to look through, who sees less. */
export function notesByKind(notes: AccessNote[] = []) {
  const before = notes.filter((a) => a.reason === 'existing');
  const later = notes.filter((a) => a.reason === 'hidden_missing' || a.reason === 'not_listed');
  const unknown = notes.filter((a) => a.reason === 'not_known');
  return { before, later, unknown, less: notes.filter((a) => a.reason !== 'existing' && !later.includes(a) && !unknown.includes(a)) };
}

/** Which apps go on working after a move from Jellyfin, only what was seen. docs/LIMITATIONS.md says the same at length. */
export const apps = () => {
  const works = { sign: 'tick', word: t('Geht') } as const;
  return [
    { name: 'Swiftly Player', on: t('ab 1.2.0'), ...works },
    { name: 'Findroid', on: 'Android', ...works },
    { name: 'Streamyfin', on: 'Android', ...works },
    { name: t('Jellyfin-App'), on: 'Android', sign: 'close', word: t('Geht nicht|App') },
    { name: t('Jellyfin-App'), on: t('Fernseher von Samsung und LG, noch nicht'), sign: 'clock', word: t('Geht noch nicht') }
  ] as const;
};
