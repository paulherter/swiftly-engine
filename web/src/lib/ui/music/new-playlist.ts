import { mount, unmount } from 'svelte';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { v1 } from '../../api/client';
import { t } from '../../i18n';
import { stage } from '../../parts/stage';
import { libraryChanged } from '../../state/music-library.svelte';
import NameSheet from '../NameSheet.svelte';

/** Asks for a name, makes the empty playlist and opens it. */
export function newPlaylist() {
  const save = async (name: string) => {
    const p = await v1.createPlaylist(name, [], 'audio');
    libraryChanged();
    void goto(resolve('/music/playlist/[id]', { id: p.id }));
  };
  const sheet = mount(NameSheet, { target: stage(), props: { title: t('Neue Playlist'), action: t('Anlegen'), save, close: () => void unmount(sheet) } });
}
