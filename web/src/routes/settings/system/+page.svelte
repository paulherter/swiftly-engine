<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type ServerInfo, type UpdateInfo } from '#lib/api/admin';
  import { api } from '#lib/api/core';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import { RELEASES_URL } from '#lib/links';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { saveFile } from '#lib/save-file';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import { room } from '#lib/settings/storage';
  import { waitForRestart } from '#lib/settings/restart';
  import { askAgain, FIRST_START_MS, updateLine } from '#lib/settings/update-rules';
  import UpdateSheet from '#lib/settings/UpdateSheet.svelte';
  import { newerVersion } from '#lib/settings/values';
  import Wait from '#lib/settings/Wait.svelte';
  import { dayTime, since } from '#lib/settings/when';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<ServerInfo>>(loading);
  let space = $state(room([]));
  let update = $state<UpdateInfo>({ available: false });
  const newer = $derived(newerVersion(update));
  let reading = $state(false);
  let backup = $state('');
  let running = $state(false);
  /** null: this server does not have the switch */
  let history = $state<boolean | null>(null);
  let naming = $state(false);
  const flag = (r: { enabled: boolean }) => (typeof r.enabled === 'boolean' ? r.enabled : null);

  async function load() {
    view = loading;
    // Each of these is one row: what does not come leaves its row out, not the page.
    const extras = Promise.allSettled([
      admin.health().then((h) => (space = room(h.lights ?? []))),
      admin.update().then((u) => (update = u)),
      admin.backups().then((b) => (backup = b.backups?.length ? dayTime(Math.max(...b.backups.map((x) => x.createdAt))) : '')),
      admin.tasks().then((r) => (running = r.tasks.some((x) => x.state === 'running'))),
      admin.playHistory().then((r) => (history = flag(r)))
    ]);
    view = await settle(async () => {
      const [server] = await Promise.all([admin.server(), extras]);
      return server;
    });
  }
  onMount(() => void load());
  $effect(() => {
    if (view.kind === 'ready') place.values.system = newer ? t('Update') : '';
  });

  // An update that runs or waits is followed until the server goes down for it; then the page waits for the one that comes back.
  $effect(() => {
    const { progress, current } = update;
    const wait = askAgain(update);
    if (!wait || view.kind !== 'ready') return;
    const before = view.data.startedAt;
    if (progress?.phase === 'restarting') return void down(before, current);
    const timer = setTimeout(async () => {
      try {
        const u = await admin.update();
        if (u.current !== current) return location.reload();
        update = u;
      } catch {
        // The copy of the database is the last thing before the server ends. Anything else is the connection: ask again.
        if (progress?.phase === 'saving') void down(before, current);
        else update = { ...update };
      }
    }, wait);
    return () => clearTimeout(timer);
  });
  let covered = false;
  async function down(before: number, was?: string) {
    if (covered) return;
    covered = true;
    await waitForRestart(before, FIRST_START_MS);
    // The new version brings its own pages.
    const now = await admin.update().catch(() => null);
    if (now?.current !== was) return location.reload();
    covered = false;
    void load();
  }
  const change = async (to: Promise<UpdateInfo>) => {
    try {
      update = await to;
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  };
  async function open() {
    // Who plays now, not when the page was opened.
    await change(admin.update());
    reading = true;
  }
  async function look() {
    await change(admin.checkUpdate());
    if (!newer) toast(update.state === 'current' ? t('Du hast die neueste Version') : t('Das hat nicht geklappt'), update.state === 'current' ? undefined : 'warn');
  }

  const up = (s: ServerInfo) => t('Läuft seit {when}', { when: since(s.startedAt) });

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
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(s)}
    {#if newer}
      {@const line = updateLine(update, t)}
      <Cells>
        {#if update.whenFree && !update.progress}
          <Cell n="sparkle" title={t('Version {version} ist da', { version: newer })} sub={line.text} value={t('Abbrechen')} verb={t('Abbrechen')} aria-label={t('Abbrechen')} onclick={() => void change(admin.cancelUpdate())} />
        {:else if update.installable && !update.progress}
          <Cell n="sparkle" title={t('Version {version} ist da', { version: newer })} sub={line.text || undefined} badSub={line.bad} verb={t('Aktualisieren|Verb')} end="go" onclick={() => void open()} />
        {:else}<Cell n="sparkle" title={t('Version {version} ist da', { version: newer })} sub={line.text || undefined} badSub={line.bad} />{/if}
      </Cells>
    {/if}
    <Cells title={t('Server')}>
      <Cell n="pencil" title={t('Name')} value={s.name} end="go" onclick={() => (naming = true)} />
      {#if update.supported && !newer}<Cell n="drives" title={t('Version')} sub={up(s)} value={s.version} verb={t('Suchen|Verb')} aria-label={t('Nach neuer Version suchen')} onclick={() => void look()} />
      {:else}<Cell n="drives" title={t('Version')} sub={up(s)} value={s.version} verb={t('Ansehen|Verb')} aria-label={t('Neue Versionen ansehen')} onclick={() => window.open(RELEASES_URL, '_blank', 'noopener')}>{#snippet tail()}<Sign n="external" />{/snippet}</Cell>{/if}
      {#if update.supported}
        <Cell n="moon" title={t('Automatisch aktualisieren')} sub={update.window?.replace('-', '–')} on={update.auto ?? false} onclick={() => void change(admin.setAutoUpdate(!update.auto))} />
      {/if}
      {#if space.free || space.database}<Cell n="folder" title={t('Speicher')} value={space.free ? t('{n} frei', { n: space.free }) : ''} badValue={space.bad} end="go" href={href('system/storage')} />{/if}
    </Cells>
    <Cells title={t('Pflege')}>
      <Cell n="copy" title={t('Sicherungen')} value={backup} end="go" href={href('system/backups')} />
      <Cell n="playlist" title={t('Aufgaben')} value={running ? t('Läuft') : ''} end="go" href={href('system/tasks')} />
      <Cell n="library" title={t('Umzug von einem anderen Server')} end="go" href={href('system/move')} />
      <Cell n="down2" title={t('Diagnose-Datei laden')} verb={t('Laden')} onclick={() => saveFile(api('/admin/support-bundle'), 'swiftly-engine-support.json')} />
    </Cells>
    {#if history !== null}
      <Cells title={t('Verlauf')}>
        <Cell n="chart" title={t('Für den Jahresrückblick merken')} on={history} onclick={() => void keep(!history)} />
        <Cell n="trash" tone="kill" title={t('Verlauf löschen')} verb={t('Löschen')} onclick={() => void wipe()} />
      </Cells>
    {/if}
  {/snippet}
</Wait>

{#if reading}<UpdateSheet info={update} close={() => (reading = false)} go={() => { reading = false; void change(admin.runUpdate()); }} />{/if}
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
