<script lang="ts">
  // The row of Simkl: link with a code, see the numbers, say yes. Nothing changes on either side before that yes.
  import { onMount } from 'svelte';
  import { watchApi, type WatchCount, type WatchLink } from '#lib/api/watch-sync';
  import { lang, t } from '#lib/i18n';
  import { noticeAge } from '#lib/notices';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import { openMenu } from '#lib/parts/menu';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';

  let { boss }: { boss: boolean } = $props();
  let link = $state<WatchLink | null>(null);
  let id = $state<string | null>(null);

  async function load() {
    link = await watchApi.get().catch(() => link);
  }
  onMount(() => void load());
  // The yes at simkl.com and the first look happen elsewhere: ask until they are through.
  const waits = $derived(link?.state === 'connecting' || link?.state === 'checking');
  $effect(() => {
    if (!waits) return;
    const h = setInterval(() => void load(), 2500);
    return () => clearInterval(h);
  });

  async function run(go: () => Promise<WatchLink>) {
    try {
      link = await go();
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function connect() {
    // Opened at the click, filled when the address is there (a tab opened later would be blocked).
    const tab = window.open('', '_blank');
    await run(watchApi.start);
    if (tab && link?.url) tab.location.href = link.url;
    else tab?.close();
  }
  const n = (c: WatchCount | null) => t('{films} Filme, {episodes} Folgen', { films: c?.films ?? 0, episodes: c?.episodes ?? 0 });
  async function yes(l: WatchLink) {
    const text = t('Neu hier: {here}. Neu bei Simkl: {there}.', { here: n(l.toServer), there: n(l.toService) });
    if (await ask(t('Mit Simkl abgleichen?'), t('Abgleichen'), { text, warn: false })) await run(() => watchApi.put({ simklEnabled: true }));
  }
  async function change(e: HTMLElement, l: WatchLink) {
    if (!l.available) return void (id = '');
    const edit: MenuRow[] = boss ? [{ n: 'pencil', label: t('Client ID ändern'), pick: () => void watchApi.admin().then((a) => (id = a.simklClientId ?? '')).catch(() => toast(t('Das hat nicht geklappt'), 'warn')) }] : [];
    const off = l.state === 'unlinked' || l.state === 'refused';
    if (off && !boss) return void connect();
    const site: MenuRow = { n: 'external', label: t('Simkl öffnen'), pick: () => void window.open(l.url ?? 'https://simkl.com/', '_blank', 'noopener') };
    const end: MenuRow = { n: 'unlink', label: l.state === 'connecting' ? t('Abbrechen') : t('Trennen'), warn: true, pick: () => void run(watchApi.unlink) };
    const first: MenuRow[] =
      l.state === 'preview'
        ? [{ n: 'check', label: t('Abgleichen'), pick: () => void yes(l) }]
        : l.state === 'on'
          ? [{ n: 'reload', label: t('Jetzt abgleichen'), pick: () => void run(() => watchApi.put({ syncNow: true })) }, { n: 'pause', label: t('Pausieren'), pick: () => void run(() => watchApi.put({ simklEnabled: false })) }]
          : l.state === 'paused'
            ? [{ n: 'play', label: t('Fortsetzen'), pick: () => void run(() => watchApi.put({ simklEnabled: true })) }]
            : [];
    openMenu(e, { title: t('Simkl'), rows: off ? [{ n: 'plug', label: t('Verbinden'), pick: () => void connect() }, ...edit] : [...first, site, ...edit, end] });
  }
  function sub(l: WatchLink): string {
    if (l.state === 'connecting') return t('Code {code}', { code: l.code ?? '' });
    if (l.state === 'refused') return t('Nicht mehr verbunden');
    if (l.lastError) return t('Zuletzt gemeldet: {error}', { error: l.lastError });
    if (l.state === 'unlinked') return t('Filme und Serien');
    return [l.username ?? '', l.state !== 'preview' && l.lastOkAt ? t('Zuletzt abgeglichen {when}', { when: noticeAge(l.lastOkAt, Date.now(), t, lang) }) : ''].filter(Boolean).join(' · ');
  }
  const value = (l: WatchLink) =>
    !l.available ? t('Einrichten') : l.state === 'on' ? t('Ein') : l.state === 'paused' ? t('Pausiert') : l.state === 'preview' ? t('Abgleichen') : l.state === 'connecting' ? t('Wartet') : l.state === 'checking' ? t('Wird geprüft') : t('Verbinden');
  async function save(v: Record<string, string>) {
    try {
      await watchApi.setAdmin(v.id.trim());
    } catch {
      return t('Die Client ID stimmt nicht.');
    }
    await load();
  }
</script>

{#if link && (link.available || boss)}
  {@const l = link}
  <Cell n="link" title={t('Simkl')} sub={sub(l)} badSub={l.state === 'refused' || (!!l.lastError && l.state !== 'connecting')} value={value(l)} verb={value(l)} end={!l.available || (!boss && (l.state === 'unlinked' || l.state === 'refused')) ? 'go' : 'menu'} onclick={(e) => void change(e.currentTarget, l)} />
{/if}
{#if id !== null}
  <Form title={t('Simkl')} ok={t('Speichern')} {save} close={() => (id = null)} fields={[{ key: 'id', label: t('Client ID'), value: id, may: !!id, placeholder: 'simkl.com/settings/developer' }]} />
{/if}
