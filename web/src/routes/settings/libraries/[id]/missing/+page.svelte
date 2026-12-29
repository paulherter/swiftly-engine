<script lang="ts">
  // The titles whose files are gone. They stay hidden until the files are back or an administrator removes the entries here.
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount, tick } from 'svelte';
  import { admin, type MissingTitles } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { count } from '#lib/format';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { missingCount, missingLine, missingSign } from '#lib/settings/missing-rules';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  let view = $state<Load<MissingTitles>>(loading);
  let busy = $state(false);
  async function load() {
    view = loading;
    view = await settle(() => admin.missing(id));
  }
  onMount(() => void load());
  $effect(() => {
    if (view.kind === 'ready') place.title = missingCount(view.data.total);
  });

  /** A row that was pressed is off while the server works and loses the focus with it: afterwards the keyboard goes on from there. */
  async function free(at: Element | null) {
    busy = false;
    await tick();
    if (at instanceof HTMLElement && at.isConnected && document.activeElement === document.body) at.focus({ preventScroll: true });
  }
  async function more(d: MissingTitles) {
    if (busy) return;
    const at = document.activeElement;
    busy = true;
    try {
      const next = await admin.missing(id, d.titles.length);
      // Another list by now: its pages do not fit together.
      if (next.stamp === d.stamp) view = { kind: 'ready', data: { ...next, titles: [...d.titles, ...next.titles] } };
      else await load();
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    await free(at);
  }
  async function remove(d: MissingTitles) {
    const title = d.total === 1 ? t('1 fehlenden Titel entfernen?') : t('{n} fehlende Titel entfernen?', { n: count(d.total) });
    const text = t('Ist das Laufwerk verbunden? Plätze in Sammlungen und eigene Änderungen gehen verloren. Dateien werden nicht gelöscht.');
    if (busy || !(await ask(title, t('Entfernen'), { text }))) return;
    const at = document.activeElement;
    busy = true;
    try {
      const n = await admin.removeMissing(id, d.stamp);
      toast(n === 1 ? t('1 Titel entfernt') : t('{n} Titel entfernt', { n: count(n) }));
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href(`libraries/${id}`), { replace: true });
    } catch (e) {
      toast(errorText(e), 'warn');
      if ((e as { code?: string }).code === 'missing_changed') await load();
    }
    await free(at);
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells foot={d.total ? t('Kommen die Dateien wieder, sind auch die Titel wieder da.') : undefined}>
      {#each d.titles as x (x.id)}
        <Cell n={missingSign(x.kind)} title={x.title} sub={missingLine(x)} />
      {:else}<Cell tone="nix" title={t('Es fehlt nichts')} />{/each}
    </Cells>
    {#if d.titles.length < d.total}<Cells><Cell n="hist" title={t('Mehr laden')} value={t('{n} von {total}', { n: count(d.titles.length), total: count(d.total) })} disabled={busy} onclick={() => void more(d)} /></Cells>{/if}
    {#if d.total}<Cells><Cell n="trash" tone="kill" title={t('Aus der Mediathek entfernen')} disabled={busy} onclick={() => void remove(d)} /></Cells>{/if}
  {/snippet}
</Wait>
