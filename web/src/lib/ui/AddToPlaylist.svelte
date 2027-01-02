<script lang="ts">
  import { onMount } from 'svelte';
  import Sheet from '../parts/Sheet.svelte';
  import Row from '../parts/Row.svelte';
  import Btn from '../parts/Btn.svelte';
  import { toast } from '../parts/toast';
  import NameSheet from './NameSheet.svelte';
  import { v1 } from '../api/client';
  import type { Playlist } from '../api/playlists';
  import { settle, loading, type Load } from '../state/load';
  import { songCount } from '../music-library-rules';
  import { titleCount } from '../list-rules';
  import { t } from '../i18n';

  // Put titles into a playlist: pick an existing one or make a new one on the spot.
  let { itemIds, music = false, close }: { itemIds: string[]; /** songs: only the lists of the music half, by its words */ music?: boolean; close: () => void } = $props();
  let lists = $state<Load<Playlist[]>>(loading);
  // What the sheet shows: the picker, or the name field for a new list (also when there is no list yet).
  let step = $state<'pick' | 'new'>('pick');
  let busy = $state('');
  let failed = $state(false);

  async function load() {
    lists = loading;
    lists = await settle(
      () => v1.playlists().then((l) => l.filter((x) => (x.media === 'audio') === music && !x.auto).sort((a, b) => b.updatedAt - a.updatedAt)),
      (l) => l.length === 0
    );
    if (lists.kind === 'empty') step = 'new';
  }
  onMount(() => void load());

  // A title that stands in the list already is not put in twice.
  async function add(l: Playlist) {
    if (busy) return;
    busy = l.id;
    failed = false;
    try {
      const inside = l.itemCount ? new Set((await v1.playlist(l.id, { limit: 500 })).items.map((r) => r.item.id)) : new Set<string>();
      const fresh = itemIds.filter((id) => !inside.has(id));
      if (fresh.length) await v1.addToPlaylist(l.id, fresh);
      close();
      if (fresh.length) toast(t('In „{name}“', { name: l.name }));
      else toast(t('Steht schon drin'), 'info');
    } catch {
      failed = true;
      busy = '';
    }
  }
  async function create(name: string) {
    await v1.createPlaylist(name, itemIds, music ? 'audio' : undefined);
    close();
    toast(music ? t('Playlist angelegt') : t('Wiedergabeliste angelegt'));
  }
</script>

{#if step === 'new'}
  <NameSheet title={music ? t('Neue Playlist') : t('Neue Wiedergabeliste')} action={t('Anlegen')} save={create} {close} />
{:else}
  <Sheet title={music ? t('Zu Playlist hinzufügen') : t('Zur Wiedergabeliste')} {close}>
    {#if lists.kind === 'loading'}
      <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
    {:else if lists.kind === 'offline' || lists.kind === 'error'}
      <p class="s-say" role="alert">{lists.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es noch mal.')}</p>
      <div class="again"><Btn kind="word" n="reload" onclick={load}>{t('Nochmal versuchen')}</Btn></div>
    {:else if lists.kind === 'ready'}
      {#each lists.data as l (l.id)}
        <Row n="playlist" title={l.name} sub={music ? songCount(l.itemCount) : titleCount(l.itemCount)} aria-busy={busy === l.id} disabled={busy !== '' && busy !== l.id} onclick={() => add(l)} />
      {/each}
      <Row n="plus" title={music ? t('Neue Playlist') : t('Neue Wiedergabeliste')} disabled={busy !== ''} onclick={() => (step = 'new')} />
      {#if failed}<p class="s-say s-err" role="alert">{t('Das hat nicht geklappt. Versuch es noch mal.')}</p>{/if}
    {/if}
    {#snippet end()}<button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>{/snippet}
  </Sheet>
{/if}

<style>
  .wait {
    display: grid;
    gap: var(--p-8);
    padding: var(--p-8) var(--p-20) var(--p-14);
  }

  .wait span {
    height: var(--p-36);
  }

  .again {
    padding: 0 var(--p-8) var(--p-8);
  }
</style>
