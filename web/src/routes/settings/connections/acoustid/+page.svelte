<script lang="ts">
  // Songs without good tags are told by their sound (AcoustID), at night. What it is not sure of waits here for a yes.
  import { onMount } from 'svelte';
  import { admin, type AcoustStatus, type AcoustUnsure } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { percent } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type Data = { status: AcoustStatus; unsure: AcoustUnsure[] };
  let view = $state<Load<Data>>(loading);
  let asking = $state(false);
  let busy = $state('');
  const fetchAll = async (): Promise<Data> => {
    const [status, unsure] = await Promise.all([admin.acoustid(), admin.acoustidUnsure()]);
    return { status, unsure };
  };
  async function load() {
    view = loading;
    view = await settle(fetchAll);
  }
  onMount(() => void load());

  async function save(v: Record<string, string>) {
    try {
      await admin.acoustidKey(v.key.trim());
    } catch (e) {
      return errorText(e);
    }
    view = await settle(fetchAll);
  }
  async function accept(u: AcoustUnsure) {
    if (busy) return;
    busy = u.fileId;
    try {
      await admin.acoustidAccept(u.fileId);
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, unsure: view.data.unsure.filter((x) => x !== u && x.fileId !== u.fileId) } };
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    busy = '';
  }
  const trouble = (s: AcoustStatus) =>
    !s.keySet ? '' : !s.fingerprintsPossible ? t('Dieses ffmpeg kann keine Hörproben erkennen, die Erkennung bleibt aus.') : s.problem === 'bad_key' ? t('AcoustID lehnt den Schlüssel ab. Prüf ihn auf acoustid.org.') : s.problem === 'unreachable' ? t('AcoustID antwortet nicht. Es klappt in der nächsten Nacht wieder.') : '';
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {@const s = d.status}
    <Cells>
      <Cell n="key" title={t('AcoustID-Schlüssel')} value={s.keySet ? '••••••••••••' : t('Keiner')} sub={trouble(s) || undefined} badSub end="go" verb={s.keySet ? t('Ändern') : t('Eintragen')} onclick={() => (asking = true)} />
      {#if s.keySet && !trouble(s)}<Cell n="music" title={t('Erkannt')} value={String(s.matched)} />{/if}
    </Cells>
    {#if d.unsure.length}
      <Cells title={t('Unsicher')}>
        {#each d.unsure as u (u.fileId)}
          <Cell n="music" title={`${u.title} · ${u.artist}`} sub={[u.album, u.fileName, percent(Math.round(u.score * 100))].filter(Boolean).join(' · ')} verb={t('Das stimmt')} aria-label={t('{name} stimmt', { name: u.title })} disabled={busy === u.fileId} onclick={() => void accept(u)}>{#snippet tail()}<span class="s-cv">{t('Das stimmt')}</span>{/snippet}</Cell>
        {/each}
      </Cells>
    {/if}
  {/snippet}
</Wait>
{#if asking}
  <Form title={t('Titel erkennen')} text={t('Einen kostenlosen Schlüssel gibt es auf acoustid.org: dort anmelden und eine neue Anwendung eintragen.')} ok={t('Speichern')} said={t('Gespeichert')} fields={[{ key: 'key', label: t('AcoustID-Schlüssel'), type: 'password' }]} {save} close={() => (asking = false)} />
{/if}
