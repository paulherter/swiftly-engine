<script lang="ts">
  // What is wrong with the server, each with the way to where it is put right: on top of the overview, and not there when all is well.
  import { onMount } from 'svelte';
  import { databaseNotes, lightLine, proxyTitle } from '../admin-labels';
  import { admin, type AdminHealth } from '../api/admin';
  import { t } from '../i18n';
  import { OUTSIDE_URL } from '../links';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { mostMissing } from './missing-rules';
  import { href } from './pages';

  let lights = $state<AdminHealth['lights']>([]);
  /** what the server did with its database at the last start */
  let notes = $state<string[]>([]);
  /** the library the warning leads to; '' = nothing is missing any more, null = not known */
  let missingFrom = $state<string | null>(null);

  async function missing(named?: string) {
    const all = await admin.libraries();
    return mostMissing(await Promise.all(all.map(async ({ id }) => ({ id, total: (await admin.missing(id, 0, 1)).total }))), named);
  }
  async function look() {
    const h = await admin.health().catch(() => null);
    if (!h) return;
    const now = h.lights ?? [];
    const warning = now.find((l) => l.code === 'media_vanished');
    missingFrom = warning ? await missing(warning.args?.library).catch(() => null) : null;
    notes = databaseNotes(h.problems, t);
    lights = now;
  }
  onMount(() => {
    void look();
    const timer = setInterval(() => void (!document.hidden && look()), 60_000);
    return () => clearInterval(timer);
  });

  const light = (id: string) => lights.find((l) => l.id === id);
  const bad = (id: string) => ['degraded', 'broken'].includes(light(id)?.status ?? '');
  const vanished = $derived(light('media')?.code === 'media_vanished');
  // The warning stands until the next look of the server; when nothing is missing any more it is over.
  const media = $derived(!light('media') || !bad('media') || (vanished && missingFrom === '') ? '' : lightLine(light('media')!, t));
  const list = $derived(vanished && missingFrom ? href(`libraries/${missingFrom}/missing`) : undefined);
</script>

{#if notes.length || bad('database') || bad('disk')}
  <Cells>
    {#if bad('database')}<Cell n="box" title={t('Datenbank')} sub={t('Beschädigt')} badSub end="go" href={href('system/backups')} />{/if}
    {#each notes as note (note)}<Cell n="box" title={t('Datenbank')} sub={note} badSub end="go" href={href('system/backups')} />{/each}
    {#if bad('disk')}<Cell n="folder" title={t('Speicher')} sub={t('Fast voll')} badSub end="go" href={href('system/storage')} />{/if}
  </Cells>
{/if}
<!-- design: allow a fact: who deleted the files has to know that the entries can go -->
{#if media}<Cells foot={list && t('Hast du sie selbst gelöscht, kannst du die Einträge hier entfernen.')}><Cell n="folder" title={t('Medienordner')} sub={media} badSub end={list ? 'go' : undefined} href={list} /></Cells>{/if}
{#if light('home') || light('proxy')}
  <Cells>
    {#if light('home')}<Cell n="warnO" title={t('Zu Hause und außen nicht unterscheidbar')} sub={lightLine(light('home')!, t)} badSub />{/if}
    {#if light('proxy')}<Cell n="warnO" title={proxyTitle(light('proxy')!, t)} sub={lightLine(light('proxy')!, t)} badSub />{/if}
    <Cell n="external" title={t('Anleitung öffnen')} verb={t('Öffnen')} onclick={() => window.open(OUTSIDE_URL, '_blank', 'noopener')} />
  </Cells>
{/if}
