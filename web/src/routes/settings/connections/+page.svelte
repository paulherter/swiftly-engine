<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type NoticeRelay, type TmdbState } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { pluginsApi } from '#lib/api/plugins';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  type Data = { proxy: boolean; relay: NoticeRelay | null; hooks: number; plugins: number | null; keys: number; inbound: number; apps: boolean | null; subtitles: boolean | null; tmdb: TmdbState | null; acoustid: boolean | null };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [server, relay, hooks, plugins, keys, inbound, apps, subtitles, tmdb, acoustid] = await Promise.all([
        admin.server(),
        // Without the notices the way to the phones is not there either.
        admin.noticeRelay().then((r) => (typeof r.enabled === 'boolean' ? r : null), () => null),
        admin.notifications().then((r) => r.targets.length),
        pluginsApi.list().then((l) => l.length, () => null),
        admin.apiKeys().then((k) => k.length),
        features.on('hooks') ? admin.inboundHooks().then((h) => h.length, () => 0) : 0,
        v1.appsPassword().then((r) => r.enabled, () => null),
        admin.subtitles().then((s) => s.configured, () => null),
        admin.tmdbKey().catch(() => null),
        features.musicFetch ? admin.acoustid().then((a) => a.keySet, () => null) : null
      ]);
      return { proxy: server.proxy.seen, relay, hooks, plugins, keys, inbound, apps, subtitles, tmdb, acoustid };
    });
  }
  onMount(() => void load());

  async function flip(d: Data, was: NoticeRelay) {
    view = { kind: 'ready', data: { ...d, relay: { ...was, enabled: !was.enabled, state: 'unused' } } };
    let relay = was;
    try {
      relay = await admin.setNoticeRelay(!was.enabled);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, relay } };
  }
  // On keeps passwords, off deletes them: both are asked first.
  async function flipApps(was: boolean) {
    if (was && !(await ask(t('Gespeicherte Passwörter löschen?'), t('Ausschalten'), { text: t('Apps wie Feishin können sich dann nicht mehr anmelden. Schaltest du es wieder ein, meldet sich jeder erst einmal normal bei Swiftly an.') }))) return;
    if (!was && !(await ask(t('Passwörter für Musik-Apps speichern?'), t('Einschalten|Schalter'), { text: t('Damit du dich in Apps wie Feishin anmelden kannst, speichert Swiftly dein Passwort verschlüsselt. Beim Ausschalten werden alle gespeicherten Passwörter gelöscht.') }))) return;
    const show = (apps: boolean) => {
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, apps } };
    };
    show(!was);
    try {
      show((await v1.setAppsPassword(!was)).enabled);
    } catch {
      show(was);
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const trouble = (r: NoticeRelay) => (r.state === 'unreachable' ? t('Dienst nicht erreichbar') : r.state === 'wrong_clock' ? t('Die Uhr des Servers geht falsch') : r.state === 'blocked' ? t('Der Dienst nimmt nichts an') : undefined);
  const many = (n: number) => (n ? String(n) : t('Keine'));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells>
      <Cell n="globe" title={t('Fernzugriff')} value={d.proxy ? t('Proxy erkannt') : ''} end="go" href={href('connections/remote')} />
      {#if d.relay}{@const r = d.relay}<Cell n="mobile" title={t('Mitteilungen aufs Handy')} sub={r.enabled ? trouble(r) : undefined} badSub on={r.enabled} onclick={() => void flip(d, r)} />{/if}
    </Cells>
    <Cells title={t('Dienste')}>
      <Cell n="capO" title={t('OpenSubtitles')} value={d.subtitles === null ? '' : d.subtitles ? t('Ein') : t('Aus')} end="go" href={href('connections/subtitles')} />
      <Cell n="image" title={t('TMDB')} value={d.tmdb === null ? '' : d.tmdb.set ? t('Eigener') : d.tmdb.builtIn ? t('Eingebaut') : t('Keiner')} end="go" href={href('connections/tmdb')} />
      {#if features.musicFetch}<Cell n="music" title={t('Titel erkennen')} value={d.acoustid === null ? '' : d.acoustid ? t('Ein') : t('Aus')} end="go" href={href('connections/acoustid')} />{/if}
    </Cells>
    <Cells title={t('Andere Programme')}>
      <Cell n="link" title={t('Webhooks')} value={many(d.hooks + d.inbound)} end="go" href={href('connections/webhooks')} />
      {#if d.plugins !== null}<Cell n="box" title={t('Plugins')} value={many(d.plugins)} end="go" href={href('connections/plugins')} />{/if}
      <Cell n="key" title={t('API-Schlüssel')} value={many(d.keys)} end="go" href={href('connections/keys')} />
    </Cells>
    {#if d.apps !== null}{@const on = d.apps}
      <Cells><Cell n="music" title={t('Anmelden mit Musik-Apps')} {on} onclick={() => void flipApps(on)} /></Cells>
    {/if}
  {/snippet}
</Wait>
