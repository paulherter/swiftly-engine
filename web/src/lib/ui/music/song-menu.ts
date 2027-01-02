import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import type { TrackRow } from '../../api/music';
import { t } from '../../i18n';
import { openMenu } from '../../parts/menu';
import type { MenuRow } from '../../parts/Menu.svelte';
import { toast } from '../../parts/toast';
import { trackArtist } from '../../music-rules';
import { likes } from '../../state/likes.svelte';
import { music } from '../../state/music-player.svelte';
import { askDeleteRows } from './ask-delete.svelte';
import { addToPlaylist } from './Plus.svelte';

const sorry = () => void toast(t('Das hat nicht geklappt'), 'warn');
/** Endless music around a song, an album or an artist. It can begin with the song that plays already, so it says that it runs. */
export const startMix = (seed: string) =>
  music.startRadio(seed).then((ok) => void (ok ? toast(t('Mix läuft')) : toast(t('Dazu findet Swiftly noch nichts Passendes.'), 'info')), sorry);
export const playNext = (tracks: TrackRow[]) => (music.playNext(tracks), void toast(t('Kommt als Nächstes')));
export const playLast = (tracks: TrackRow[]) => (music.addToQueue(tracks), void toast(t('Ans Ende der Warteschlange')));

/** Everyone on a song who has a page, each once: tags may name a person twice. */
export const people = (tr: TrackRow): { id: string; name: string }[] => {
  const all = tr.artists?.length ? tr.artists : tr.artist ? [tr.artist] : tr.albumArtist ? [tr.albumArtist] : [];
  return all.filter((a, i): a is { id: string; name: string } => !!a.id && all.findIndex((b) => b.id === a.id) === i);
};

/** The menu of a song, the same everywhere. `here`: the page it stands on, which needs no way to itself. */
export function songMenu(b: HTMLElement, tr: TrackRow, { here = '', more = [] }: { here?: string; more?: MenuRow[] } = {}) {
  const on = likes.has(tr);
  const ways: MenuRow[] = [
    ...(tr.album && tr.album.id !== here ? [{ n: 'music' as const, label: t('Zum Album'), pick: () => void goto(resolve('/music/album/[id]', { id: tr.album!.id })) }] : []),
    ...people(tr).filter((a) => a.id !== here).map((a): MenuRow => ({ n: 'person', label: t('Zu {name}', { name: a.name }), pick: () => void goto(resolve('/music/artist/[id]', { id: a.id })) }))
  ];
  const wish = askDeleteRows(tr.id);
  openMenu(b, {
    title: tr.title,
    sub: trackArtist(tr),
    rows: [
      { n: 'next', label: t('Als Nächstes'), pick: () => playNext([tr]) },
      { n: 'queue', label: t('Ans Ende der Warteschlange'), pick: () => playLast([tr]) },
      { n: 'sparkle', label: t('Mix starten'), pick: () => void startMix(tr.id) },
      'line',
      { n: 'plus', label: t('Zu Playlist hinzufügen'), pick: () => addToPlaylist([tr.id]) },
      { n: 'heart', label: on ? t('Aus Lieblingssongs entfernen') : t('Zu Lieblingssongs hinzufügen'), pick: () => void likes.set(tr, !on) },
      ...(ways.length ? ['line' as const, ...ways] : []),
      ...(more.length ? ['line' as const, ...more] : []),
      ...(wish.length ? ['line' as const, ...wish] : [])
    ]
  });
}
