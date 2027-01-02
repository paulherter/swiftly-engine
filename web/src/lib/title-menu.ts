// The menu of a tile (right click, menu key, long press), as in the Mac app.
import { mount, unmount } from 'svelte';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { v1 } from './api/client';
import type { Item, UserDataPatch } from './api/types';
import { deviceMenu, type ToPlay } from './device-menu';
import { t } from './i18n';
import { openMenu } from './parts/menu';
import type { MenuRow } from './parts/Menu.svelte';
import { toast } from './parts/toast';
import { resumeMs } from './player/logic';
import { marks } from './state/marks.svelte';
import { remote } from './state/remote.svelte';
import { session } from './state/session.svelte';
import { allEpisodes } from './title/detail';
import AddToCollection from './ui/AddToCollection.svelte';
import AddToPlaylist from './ui/AddToPlaylist.svelte';

/** A sheet that puts titles somewhere, from anywhere. */
function putInto(what: typeof AddToPlaylist | typeof AddToCollection, itemIds: string[]) {
  const back = document.activeElement as HTMLElement | null;
  let there = true;
  const sheet = mount(what, {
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
export const addToPlaylist = (itemIds: string[]) => putInto(AddToPlaylist, itemIds);
export const addToCollection = (itemIds: string[]) => putInto(AddToCollection, itemIds);

/** Titles into a playlist: of a series all its episodes. */
export async function listTitles(items: Item[]) {
  try {
    const ids: string[] = [];
    for (const i of items) ids.push(...(i.kind === 'series' ? (await allEpisodes(i.id)).map((e) => e.id) : [i.id]));
    if (ids.length) addToPlaylist(ids);
    else toast(t('Dazu gibt es keine Datei.'), 'warn');
  } catch {
    failed();
  }
}

const failed = () => toast(t('Das hat nicht geklappt'), 'warn');

/** Playing a series means its next episode. */
export async function play(item: Item) {
  try {
    const it = item.kind === 'series' ? (await v1.next(item.id)).episode : item;
    if (it) await goto(resolve('/play/[id]', { id: it.id }));
    else toast(t('Dazu gibt es keine Datei.'), 'warn');
  } catch {
    failed();
  }
}

/** What another device gets: a series means its next episode, the place comes along. */
async function toPlay(item: Item): Promise<ToPlay | undefined> {
  const it = item.kind === 'series' ? (await v1.next(item.id)).episode : item;
  return it && { id: it.id, startMs: resumeMs({ ...it, userData: marks.of(it) }) };
}

/** The rows of the menu. `row`: the tile stands in "Weiterschauen" or "Nächste Folge" and can go from there. `choose`: starts choosing several in this list. */
export function titleRows(anchor: HTMLElement, item: Item, row?: 'continue' | 'next', choose?: () => void): MenuRow[] {
  const ud = marks.of(item);
  const set = (patch: UserDataPatch) => void marks.set(item.id, patch).catch(failed);
  const rows: (MenuRow | false)[] = [
    { n: 'play', label: t('Abspielen'), pick: () => void play(item) },
    item.kind !== 'episode' && { n: ud?.isFavorite ? 'bookmarkF' : 'bookmarkO', label: ud?.isFavorite ? t('Nicht mehr merken') : t('Merken'), pick: () => set({ isFavorite: !ud?.isFavorite }) },
    { n: ud?.played ? 'close' : 'check', label: ud?.played ? t('Als nicht gesehen') : t('Als gesehen'), pick: () => set({ played: !ud?.played }) },
    { n: 'listplus', label: t('Zur Wiedergabeliste'), pick: () => void listTitles([item]) },
    session.user?.isAdmin === true && (item.kind === 'movie' || item.kind === 'series') && { n: 'plus', label: t('Zur Sammlung'), pick: () => addToCollection([item.id]) },
    remote.targets.length > 0 && { n: 'cast', label: t('Abspielen auf …'), pick: () => deviceMenu(anchor, () => toPlay(item)) },
    // An episode without a place would come right back as the next one.
    !!row && { n: 'minus', label: row === 'next' ? t('Aus Nächste Folge') : t('Aus Weiterschauen'), pick: () => set({ ...(row === 'continue' && { positionMs: 0 }), dismissed: true }) },
    !!choose && { n: 'checkC', label: t('Mehrere wählen'), pick: choose }
  ];
  return rows.filter((r): r is MenuRow => !!r);
}
export const titleMenu = (anchor: HTMLElement, item: Item, title: string, row?: 'continue' | 'next', choose?: () => void) => openMenu(anchor, { title, rows: titleRows(anchor, item, row, choose) });
