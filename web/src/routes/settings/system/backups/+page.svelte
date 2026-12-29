<script lang="ts">
  import { onMount } from 'svelte';
  import { lightLine } from '#lib/admin-labels';
  import { admin, type BackupFile, type BackupList } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { api } from '#lib/api/core';
  import { errorText } from '#lib/api/error-text';
  import { size } from '#lib/format';
  import { hideAfter } from '#lib/hide-after';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { saveFile } from '#lib/save-file';
  import Form from '#lib/settings/Form.svelte';
  import { waitForRestart } from '#lib/settings/restart';
  import Wait from '#lib/settings/Wait.svelte';
  import { dayTime } from '#lib/settings/when';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<BackupList>>(loading);
  let busy = $state(false);
  let code = $state('');
  let entering = $state(false);
  async function load() {
    view = loading;
    view = await settle(() => admin.backups());
  }
  onMount(() => void load());

  async function now() {
    busy = true;
    try {
      await admin.backupNow();
      view = { kind: 'ready', data: await admin.backups() };
      toast(t('Gesichert'));
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    busy = false;
  }

  async function show() {
    try {
      code = (await admin.recoveryCode()).code;
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  // The code opens the backups: it leaves the screen by itself.
  $effect(() => {
    if (code) return hideAfter(() => (code = ''));
  });

  /** The start time before the server is told to go down: the way to know the one that comes back. */
  const started = () => v1.system().then((s) => s.startedAt);
  async function back(before: number) {
    code = '';
    await waitForRestart(before);
    void load();
  }
  async function restore(b: BackupFile) {
    const text = t('Der Server startet neu und ist wieder auf dem Stand von {when}. Alles danach ist weg, deine Filme und Serien bleiben.', { when: dayTime(b.createdAt) });
    if (!(await ask(t('Sicherung wiederherstellen?'), t('Wiederherstellen'), { text }))) return;
    busy = true;
    try {
      const before = await started();
      await admin.restoreBackup(b.id);
      busy = false;
      await back(before);
    } catch (e) {
      busy = false;
      toast(errorText(e), 'warn');
    }
  }
  async function enter(v: Record<string, string>) {
    try {
      const before = await started();
      if (!(await admin.enterRecoveryCode(v.code.trim())).restarting) return t('Diesen Code benutzt der Server schon.');
      void back(before);
    } catch (e) {
      return errorText(e);
    }
  }

  const choose = (at: HTMLElement, b: BackupFile) =>
    openMenu(at, {
      title: dayTime(b.createdAt),
      rows: [
        { n: 'down2', label: t('Herunterladen'), pick: () => saveFile(api(`/admin/backups/${encodeURIComponent(b.id)}/download`)) },
        { n: 'hist', label: t('Wiederherstellen'), warn: true, off: busy, pick: () => void restore(b) }
      ]
    });
  const days = (n: number) => (n === 1 ? t('1 Tag') : t('{n} Tage', { n }));
  const weeks = (n: number) => (n === 1 ? t('1 Woche') : t('{n} Wochen', { n }));
  const why = (b: BackupFile) =>
    [b.reason === 'manual' ? t('Von dir angelegt') : b.reason === 'update' ? t('Vor einem Update') : b.reason === 'restore' ? t('Vor dem Wiederherstellen') : '', b.place === 'second' ? t('Zweiter Ort') : ''].filter(Boolean).join(' · ');
  type Second = NonNullable<BackupList['secondPlace']>;
  const place = (s: Second) =>
    s.state === 'ok' ? [s.folder, s.newestAt ? dayTime(s.newestAt) : ''].filter(Boolean).join(' · ') : lightLine({ id: 'backup_second', status: '', line: s.state, code: `second_${s.state}`, args: { path: s.folder } }, t);
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells>
      {#if d.available}<Cell n="copy" title={busy ? t('Sichert …') : t('Jetzt sichern')} verb={t('Sichern|Verb')} disabled={busy} onclick={() => void now()} />{/if}
      {#if d.everyHours}<Cell n="clock" title={t('Automatisch')} value={d.everyHours === 1 ? t('Jede Stunde') : t('Alle {n} Stunden', { n: d.everyHours })} />{/if}
      {#if d.keepDaily || d.keepWeekly}<Cell n="stack" title={t('Aufgehoben')} sub={t('{days} und {weeks}', { days: days(d.keepDaily ?? 0), weeks: weeks(d.keepWeekly ?? 0) })} />{/if}
      {#if d.secondPlace}{@const s = d.secondPlace}<Cell n={s.state === 'ok' ? 'folder' : 'warnO'} title={t('Zweiter Ort')} sub={place(s)} badSub={s.state !== 'ok'} />{/if}
      {#if d.available}<Cell n="key" title={t('Wiederherstellungscode').replace('ungscode', 'ungs\u00ADcode')} value={code ? t('Verbergen') : t('Anzeigen')} verb={code ? t('Verbergen') : t('Anzeigen')} onclick={() => (code ? (code = '') : void show())} />{/if}
      {#if code}<div class="s-cell code">{code}</div>{/if}
      {#if d.unreadableKeys?.length}<Cell n="warnO" title={t('Schlüssel nicht lesbar')} verb={t('Eintragen')} sub={d.unreadableKeys.join(', ')} badSub end="go" onclick={() => (entering = true)} />{/if}
    </Cells>
    <Cells title={t('Vorhanden')}>
      {#each d.backups as b (b.id)}
        <Cell n="sync" title={dayTime(b.createdAt)} sub={why(b) || undefined} value={size(b.bytes)} aria-haspopup="menu" onclick={(e) => choose(e.currentTarget, b)}>{#snippet tail()}<Sign n="dots" />{/snippet}</Cell>
      {:else}<Cell tone="nix" title={t('Noch keine Sicherung')} />{/each}
    </Cells>
  {/snippet}
</Wait>
{#if entering}<Form title={t('Schlüssel wieder lesbar machen')} ok={t('Übernehmen und neu starten')} fields={[{ key: 'code', label: t('Wiederherstellungscode des alten Servers') }]} save={enter} close={() => (entering = false)} />{/if}

<style>
  .code {
    display: block;
    padding: var(--p-18);
    font-size: var(--p-17);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: var(--p-26);
    letter-spacing: .06em;
    overflow-wrap: anywhere;
    user-select: all;
  }
</style>
