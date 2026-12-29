// The menu of a tile (right click, menu key, long press), as in the Mac app.
import { mount, unmount } from 'svelte';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { v1 } from './api/client';
import { everyPage } from './api/every-page';
import type { Item, UserDataPatch } from './api/types';
import { deviceMenu, type ToPlay } from './device-menu';
import { t } from './i18n';
import { openMenu } from './parts/menu';
import type { MenuRow } from './parts/Menu.svelte';
import { toast } from './parts/toast';
import { resumeMs, seriesTarget } from './player/logic';
import { marks } from './state/marks.svelte';
import { remote } from './state/remote.svelte';
import AddToPlaylist from './ui/AddToPlaylist.svelte';

/** The sheet that puts titles into a playlist, from anywhere. */
export function addToPlaylist(itemIds: string[]) {
  const back = document.activeElement as HTMLElement | null;
  let there = true;
  const sheet = mount(AddToPlaylist, {
    target: document.body,
    props: {
      itemIds,
      close: () => {
        if (!there) return;
        there = false;
        void unmount(sheet);
        if (back?.isConnected) back.focus({ preventScroll: true });
      }
    }
  });
}

const episodes = (id: string) => everyPage((cursor) => v1.items({ parentId: id, kind: 'episode', recursive: true, limit: 500, cursor }));
const failed = () => toast(t('Das hat nicht geklappt'), 'warn');

/** Playing a series means its next episode. */
export async function play(item: Item) {
  try {
    const it = item.kind === 'series' ? seriesTarget(await episodes(item.id))?.episode : item;
    if (it) await goto(resolve('/play/[id]', { id: it.id }));
    else toast(t('Dazu gibt es keine Datei.'), 'warn');
  } catch {
    failed();
  }
}

/** What another device gets: a series means its next episode, the place comes along. */
async function toPlay(item: Item): Promise<ToPlay | undefined> {
  const it = item.kind === 'series' ? seriesTarget(await episodes(item.id))?.episode : item;
  return it && { id: it.id, startMs: resumeMs({ ...it, userData: marks.of(it) }) };
}

/** The rows of the menu. `watching`: the tile stands in "Weiterschauen". */
export function titleRows(anchor: HTMLElement, item: Item, watching: boolean): MenuRow[] {
  const ud = marks.of(item);
  const set = (patch: UserDataPatch) => void marks.set(item.id, patch).catch(failed);
  const rows: (MenuRow | false)[] = [
    { n: 'play', label: t('Abspielen'), pick: () => void play(item) },
    item.kind !== 'episode' && { n: ud?.isFavorite ? 'bookmarkF' : 'bookmarkO', label: ud?.isFavorite ? t('Nicht mehr merken') : t('Merken'), pick: () => set({ isFavorite: !ud?.isFavorite }) },
    { n: ud?.played ? 'close' : 'check', label: ud?.played ? t('Als nicht gesehen') : t('Als gesehen'), pick: () => set({ played: !ud?.played }) },
    {
      n: 'listplus',
      label: t('Zur Wiedergabeliste'),
      pick: () => (item.kind === 'series' ? void episodes(item.id).then((l) => addToPlaylist(l.map((e) => e.id)), failed) : addToPlaylist([item.id]))
    },
    remote.targets.length > 0 && { n: 'cast', label: t('Abspielen auf …'), pick: () => deviceMenu(anchor, () => toPlay(item)) },
    watching && { n: 'minus', label: t('Aus Weiterschauen'), pick: () => set({ positionMs: 0 }) }
  ];
  return rows.filter((r): r is MenuRow => !!r);
}
export const titleMenu = (anchor: HTMLElement, item: Item, title: string, watching = false) => openMenu(anchor, { title, rows: titleRows(anchor, item, watching) });
