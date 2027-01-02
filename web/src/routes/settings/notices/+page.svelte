<script lang="ts">
  import { noticesApi, type NoticeDevice, type NoticePref } from '#lib/api/notices';
  import { lang, t } from '#lib/i18n';
  import { noticeAge } from '#lib/notices';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { toast } from '#lib/parts/toast';
  import { deviceSign } from '#lib/remote-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { noticeGroups, prefsFor, sayOf, says, type NoticeTopic, type Say } from '#lib/settings/notice-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { features } from '#lib/state/features.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { session } from '#lib/state/session.svelte';
  import { onMount } from 'svelte';

  type Data = { prefs: NoticePref[]; devices: NoticeDevice[] };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [prefs, devices] = await Promise.all([noticesApi.settings(), noticesApi.devices()]);
      return { prefs, devices };
    });
  }
  onMount(() => {
    void requestsFlag.refresh();
    void load();
  });
  const groups = $derived(noticeGroups({ admin: session.user?.isAdmin === true, requests: requestsFlag.enabled, music: features.music }));
  const no = () => toast(t('Das hat nicht geklappt'), 'warn');

  const put = (next: NoticePref[]) => {
    if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, prefs: view.data.prefs.map((p) => next.find((x) => x.event === p.event) ?? p) } };
  };
  async function set(r: NoticeTopic, s: Say, prefs: NoticePref[]) {
    if (s === 'own') return;
    const next = prefsFor(r, s, prefs);
    const was = prefs.filter((p) => next.some((x) => x.event === p.event));
    put(next);
    try {
      await noticesApi.saveSettings(next);
    } catch {
      put(was);
      no();
    }
  }
  async function remove(d: NoticeDevice) {
    try {
      await noticesApi.removeDevice(d.id);
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, devices: view.data.devices.filter((x) => x.id !== d.id) } };
    } catch {
      no();
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(v)}
    {#each groups as g (g.title ?? '')}
      <Cells title={g.title}>
        {#each g.rows as r (r.id)}
          {@const now = sayOf(r, v.prefs)}
          {#if now}<Choice n={r.n} title={r.title} list={says(r, now)} value={now} change={(s) => void set(r, s, v.prefs)} />{/if}
        {/each}
      </Cells>
    {/each}
    <Cells title={t('Geräte')}>
      {#each v.devices as d (d.id)}
        <Cell
          n={deviceSign({ deviceName: d.name, app: d.platform })}
          title={d.name}
          sub={[d.app, d.lastSeenAt ? noticeAge(d.lastSeenAt, Date.now(), t, lang) : ''].filter(Boolean).join(' · ')}
          aria-haspopup="menu"
          onclick={(e) => openMenu(e.currentTarget, { title: d.name, rows: [{ n: 'trash', label: t('Entfernen'), warn: true, pick: () => void remove(d) }] })}>{#snippet tail()}<Sign n="dots" />{/snippet}</Cell
        >
      {:else}<Cell tone="nix" title={t('Noch keine Geräte')} />{/each}
    </Cells>
  {/snippet}
</Wait>
