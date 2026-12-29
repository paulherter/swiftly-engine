<script lang="ts">
  import Sheet from '../parts/Sheet.svelte';
  import Lab from '../parts/Lab.svelte';
  import Field from '../parts/Field.svelte';
  import Row from '../parts/Row.svelte';
  import ChipList from './ChipList.svelte';
  import { v1 } from '../api/client';
  import { errorText } from '../api/error-text';
  import { listChanged } from '../api/identify';
  import type { EpisodeBatch, ListChange } from '../api/identify';
  import { t } from '../i18n';

  // One change for every chosen episode of a season or series (one call, all or nothing): names to add and
  // to take away, the age rating, and whether a refresh leaves these fields alone. `parentId` is the season or the series.
  let { parentId, ids, close, saved }: { parentId: string; ids: string[]; close: () => void; saved: () => void } = $props();
  const uid = $props.id();

  const KEYS = ['genres', 'studios', 'tags'] as const;
  type Key = (typeof KEYS)[number];
  const words: Record<Key, () => { more: string; less: string; one: string }> = {
    genres: () => ({ more: t('Genres dazu'), less: t('Genres weg'), one: t('Genre hinzufügen') }),
    studios: () => ({ more: t('Studios dazu'), less: t('Studios weg'), one: t('Studio hinzufügen') }),
    tags: () => ({ more: t('Tags dazu'), less: t('Tags weg'), one: t('Tag hinzufügen') })
  };
  let lists = $state<Record<Key, ListChange>>({ genres: { add: [], remove: [] }, studios: { add: [], remove: [] }, tags: { add: [], remove: [] } });
  let rating = $state('');
  let keep = $state(true);
  let busy = $state(false);
  let problem = $state('');

  /** What goes to the server: only the fields that were touched. */
  function body() {
    const b: EpisodeBatch = { ids };
    const named: string[] = KEYS.filter((k) => listChanged(lists[k]));
    for (const k of KEYS) if (named.includes(k)) b[k] = lists[k];
    if (rating.trim()) (b.officialRating = rating.trim()), named.push('official_rating');
    return { edit: b, named };
  }
  const nothing = $derived(!KEYS.some((k) => listChanged(lists[k])) && !rating.trim());

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (busy || nothing) return;
    busy = true;
    problem = '';
    try {
      const { edit, named } = body();
      await v1.editEpisodes(parentId, edit);
      // The server locks what an edit writes; left open means a second call.
      if (!keep) await v1.editEpisodes(parentId, { ids, unlockFields: named });
      saved();
      close();
    } catch (err) {
      busy = false;
      problem = errorText(err);
    }
  }
</script>

<Sheet title={ids.length === 1 ? t('1 Folge bearbeiten') : t('{n} Folgen bearbeiten', { n: ids.length })} {close}>
  <form id="{uid}-f" onsubmit={save}>
    <Lab name={t('Altersfreigabe')}><Field label={t('Altersfreigabe')} placeholder="FSK 12" maxlength={32} autocomplete="off" bind:value={rating} /></Lab>
    {#each KEYS as k (k)}
      {@const w = words[k]()}
      <Lab name={w.more}><ChipList items={lists[k].add} label={w.more} addLabel={w.one} change={(n) => (lists[k].add = n)} /></Lab>
      <Lab name={w.less}><ChipList items={lists[k].remove} label={w.less} addLabel={t('Name')} change={(n) => (lists[k].remove = n)} /></Lab>
    {/each}
    <Row kind="switch" title={t('Vor dem Aktualisieren schützen')} on={keep} disabled={busy} onclick={() => (keep = !keep)} />
    {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  </form>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="submit" form="{uid}-f" aria-busy={busy} disabled={busy || nothing}>{t('Sichern')}</button>
  {/snippet}
</Sheet>
