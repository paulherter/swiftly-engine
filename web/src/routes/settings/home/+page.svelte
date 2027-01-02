<script lang="ts">
  import { onMount } from 'svelte';
  import { v1 } from '#lib/api/client';
  import { meApi, type HomeLayoutRow } from '#lib/api/me';
  import { arrangeHome, isCustom, latestId, setHidden, toSave, ARRIVED, BECAUSE, CONTINUE, MINE, NEXT_UP, type Row, type Section } from '#lib/home-layout';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import DragRows from '#lib/settings/DragRows.svelte';
  import { mine } from '#lib/settings/mine.svelte';
  import ResumeFrom from '#lib/settings/ResumeFrom.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import { session } from '#lib/state/session.svelte';
  import { homeWithoutShelves } from '#lib/state/shelves';

  type Data = { available: Section[]; saved: HomeLayoutRow[] };
  let view = $state<Load<Data>>(loading);
  let rows = $state<Row[]>([]);
  let saved: HomeLayoutRow[] = [];
  let available = $state<Section[]>([]);

  async function fetchData(): Promise<Data> {
    const [all, libs, layout] = await Promise.all([v1.home(), v1.libraries(), meApi.homeLayout()]);
    const home = homeWithoutShelves(all, libs);
    const asks = !!all.requests;
    const sections: Section[] = [
      ...(asks ? [{ id: ARRIVED, label: t('Anfrage ist da') }] : []),
      { id: CONTINUE, label: t('Weiterschauen') },
      { id: NEXT_UP, label: t('Nächste Folge') },
      ...(asks ? [{ id: MINE, label: t('Meine Anfragen') }] : []),
      ...home.latest.map((r) => ({ id: latestId(r.libraryId), label: t('Zuletzt in {name}', { name: r.name }) })),
      { id: BECAUSE, label: t('Weil du … gesehen hast') }
    ];
    return { available: sections, saved: layout.sections };
  }
  async function load() {
    view = loading;
    view = await settle(fetchData);
    if (view.kind === 'ready') {
      available = view.data.available;
      saved = view.data.saved;
      rows = arrangeHome(available, saved);
    }
  }
  onMount(() => void load());

  const custom = $derived(isCustom(rows, available));

  const no = () => toast(t('Das hat nicht geklappt'), 'warn');
  async function commit(next: Row[]) {
    const before = rows;
    rows = next;
    try {
      saved = (await meApi.saveHomeLayout(toSave(next, saved))).sections;
    } catch {
      rows = before;
      no();
    }
  }
  async function reset() {
    try {
      saved = (await meApi.resetHomeLayout()).sections;
      rows = arrangeHome(available, saved);
    } catch {
      no();
    }
  }
</script>

<Wait view={mine.view.kind === 'ready' ? view : mine.view} again={() => (void mine.again(), void load())}>
  {#snippet children()}
    <Cells>
      {#if rows.length}
        <DragRows {rows} name={(r) => r.label} label={t('Zeilen der Startseite')} sw {commit}>
          {#snippet row(r)}
            <span class="s-ct"><b>{r.label}</b></span>
            <button type="button" role="switch" aria-label={r.label} aria-checked={!r.hidden} onclick={() => void commit(setHidden(rows, r.id, !r.hidden))}><span class="s-sw"><i></i></span></button>
          {/snippet}
        </DragRows>
      {:else}<Cell tone="nix" title={t('Hier gibt es noch keine Zeilen.')} />{/if}
    </Cells>
    {#if custom}<Cells><Cell n="reload" title={t('Zurücksetzen')} onclick={() => void reset()} /></Cells>{/if}
    {#if session.user?.isAdmin}<Cells title={t('Für alle')}><ResumeFrom /></Cells>{/if}
  {/snippet}
</Wait>
