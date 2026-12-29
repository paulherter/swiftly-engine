<script lang="ts">
  import { onMount } from 'svelte';
  import { databaseNotes, lightLine, proxyTitle } from '#lib/admin-labels';
  import { admin, type AdminHealth, type ServerInfo } from '#lib/api/admin';
  import { api } from '#lib/api/core';
  import { errorText } from '#lib/api/error-text';
  import { size } from '#lib/format';
  import { t } from '#lib/i18n';
  import { OUTSIDE_URL, RELEASES_URL } from '#lib/links';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { saveFile } from '#lib/save-file';
  import Form from '#lib/settings/Form.svelte';
  import { mostMissing } from '#lib/settings/missing-rules';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import { newerVersion } from '#lib/settings/values';
  import Wait from '#lib/settings/Wait.svelte';
  import { dayTime, since } from '#lib/settings/when';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<ServerInfo>>(loading);
  let lights = $state<AdminHealth['lights']>([]);
  /** what the server did with its database at the last start */
  let notes = $state<string[]>([]);
  let newer = $state('');
  let backup = $state('');
  /** the library the warning leads to; '' = nothing is missing any more, null = not known */
  let missingFrom = $state<string | null>(null);
  let running = $state(false);
  /** null: this server does not have the switch */
  let history = $state<boolean | null>(null);
  let hidden = $state<boolean | null>(null);
  let naming = $state(false);
  const flag = (r: { enabled: boolean }) => (typeof r.enabled === 'boolean' ? r.enabled : null);

  async function missing(named?: string) {
    const all = await admin.libraries();
    return mostMissing(await Promise.all(all.map(async ({ id }) => ({ id, total: (await admin.missing(id, 0, 1)).total }))), named);
  }
  async function load() {
    view = loading;
    // Each of these is one row: what does not come leaves its row out, not the page.
    const extras = Promise.allSettled([
      admin.health().then(async (h) => {
        notes = databaseNotes(h.problems, t);
        const now = h.lights ?? [];
        const warning = now.find((l) => l.code === 'media_vanished');
        missingFrom = warning ? await missing(warning.args?.library).catch(() => null) : null;
        lights = now;
      }),
      admin.update().then((u) => (newer = newerVersion(u))),
      admin.backups().then((b) => (backup = b.backups?.length ? dayTime(Math.max(...b.backups.map((x) => x.createdAt))) : '')),
      admin.tasks().then((r) => (running = r.tasks.some((x) => x.state === 'running'))),
      admin.playHistory().then((r) => (history = flag(r))),
      admin.advanced().then((r) => (hidden = flag(r)))
    ]);
    view = await settle(async () => {
      const [server] = await Promise.all([admin.server(), extras]);
      return server;
    });
    place.values.system = newer ? t('Update') : '';
  }
  onMount(() => void load());

  const light = (id: string) => lights.find((l) => l.id === id);
  const mb = (id: string, arg: string): string => {
    const n = light(id)?.args?.[arg];
    return n && Number.isFinite(Number(n)) ? size(Number(n) * 1024 ** 2) : '';
  };
  const vanished = () => light('media')?.code === 'media_vanished';
  const bad = (id: string) => ['degraded', 'broken'].includes(light(id)?.status ?? '');

  const mediaGone = (): string => {
    const l = light('media');
    // The warning stands until the next look of the server; when nothing is missing any more it is over.
    if (!l || !bad('media') || (vanished() && missingFrom === '')) return '';
    return lightLine(l, t);
  };

  async function keep(on: boolean) {
    history = on;
    try {
      history = (await admin.setPlayHistory(on)).enabled;
    } catch {
      history = !on;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function rename(v: Record<string, string>) {
    try {
      const { name } = await admin.renameServer(v.name.trim());
      place.server = name;
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, name } };
    } catch (e) {
      return errorText(e);
    }
  }
  async function wipe() {
    if (!(await ask(t('Verlauf löschen?'), t('Löschen'), { text: t('Der Jahresrückblick fängt bei null an.') }))) return;
    try {
      await admin.clearPlayHistory();
      toast(t('Verlauf gelöscht'));
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  async function show(on: boolean) {
    hidden = on;
    try {
      const r = await admin.setAdvanced(on);
      hidden = r.enabled;
      await features.refresh();
    } catch {
      hidden = !on;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(s)}
    {#if newer}<Cells><Cell n="sparkle" title={t('Version {version} ist da', { version: newer })} /></Cells>{/if}
    {#if notes.length}<Cells>{#each notes as note (note)}<Cell n="box" title={t('Datenbank')} sub={note} badSub end="go" href={href('system/backups')} />{/each}</Cells>{/if}
    {#if mediaGone()}
      {@const list = vanished() && missingFrom ? href(`libraries/${missingFrom}/missing`) : undefined}
      <Cells foot={list && t('Hast du sie selbst gelöscht, kannst du die Einträge hier entfernen.')}><Cell n="folder" title={t('Medienordner')} sub={mediaGone()} badSub end={list ? 'go' : undefined} href={list} /></Cells>
    {/if}
    {#if light('home') || light('proxy')}
      <Cells>
        {#if light('home')}<Cell n="warnO" title={t('Zu Hause und außen nicht unterscheidbar')} sub={lightLine(light('home')!, t)} badSub />{/if}
        {#if light('proxy')}<Cell n="warnO" title={proxyTitle(light('proxy')!, t)} sub={lightLine(light('proxy')!, t)} badSub />{/if}
        <Cell n="external" title={t('Anleitung öffnen')} verb={t('Öffnen')} onclick={() => window.open(OUTSIDE_URL, '_blank', 'noopener')} />
      </Cells>
    {/if}
    <Cells title={t('Server')}>
      <Cell n="pencil" title={t('Name')} value={s.name} end="go" onclick={() => (naming = true)} />
      <Cell n="drives" title={t('Version')} value={s.version} />
      <Cell n="clock" title={t('Läuft seit')} value={since(s.startedAt)} />
      <Cell n="external" title={t('Neue Versionen ansehen')} verb={t('Ansehen|Verb')} onclick={() => window.open(RELEASES_URL, '_blank', 'noopener')} />
      {#if light('database')}<Cell n="box" title={t('Datenbank')} sub={bad('database') ? t('Beschädigt') : undefined} badSub value={mb('database', 'size')} />{/if}
      {#if mb('disk', 'mb')}<Cell n="folder" title={t('Freier Platz')} value={mb('disk', 'mb')} badValue={bad('disk')} />{/if}
      {#if mb('cache', 'used')}<Cell n="image" title={t('Zwischenspeicher')} value={mb('cache', 'used')} />{/if}
    </Cells>
    <Cells title={t('Pflege')}>
      <Cell n="copy" title={t('Sicherungen')} value={backup} end="go" href={href('system/backups')} />
      <Cell n="playlist" title={t('Aufgaben')} value={running ? t('Läuft') : ''} end="go" href={href('system/tasks')} />
      <Cell n="down2" title={t('Diagnose-Datei laden')} verb={t('Laden')} onclick={() => saveFile(api('/admin/support-bundle'), 'swiftly-engine-support.json')} />
    </Cells>
    {#if history !== null}
      <Cells title={t('Verlauf')}>
        <Cell n="chart" title={t('Für den Jahresrückblick merken')} on={history} onclick={() => void keep(!history)} />
        <Cell n="trash" tone="kill" title={t('Verlauf löschen')} verb={t('Löschen')} onclick={() => void wipe()} />
      </Cells>
    {/if}
    {#if hidden !== null}<Cells><Cell n="eyeOff" title={t('Versteckte Funktionen')} on={hidden} onclick={() => void show(!hidden)} /></Cells>{/if}
  {/snippet}
</Wait>

{#if naming && view.kind === 'ready'}
  <Form
    title={t('Name des Servers')}
    ok={t('Speichern')}
    said={t('Gespeichert')}
    save={rename}
    close={() => (naming = false)}
    fields={[{ key: 'name', label: t('Name'), value: view.data.name, max: 64 }]}
  />
{/if}
