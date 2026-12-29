<script lang="ts">
  // Own scrobbling links: ListenBrainz (token) and Last.fm (sign in at Last.fm). The server holds the tokens sealed.
  import { onMount } from 'svelte';
  import { ApiError } from '#lib/api/core';
  import { scrobbleApi, type ScrobbleLink, type ScrobbleService, type ScrobbleState } from '#lib/api/scrobbling';
  import { lang, t } from '#lib/i18n';
  import { noticeAge } from '#lib/notices';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { toast } from '#lib/parts/toast';
  import { cleanToken, linkState, visibleLinks } from '#lib/scrobbling';
  import Form from '#lib/settings/Form.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<ScrobbleState>>(loading);
  let token = $state(false);
  let opened = false;
  async function load() {
    view = await settle(() => scrobbleApi.get());
  }
  onMount(() => {
    void load();
    // Back from Last.fm: look again.
    const back = () => document.visibilityState === 'visible' && opened && void load();
    document.addEventListener('visibilitychange', back);
    return () => document.removeEventListener('visibilitychange', back);
  });

  async function run(go: () => Promise<ScrobbleState>) {
    try {
      view = { kind: 'ready', data: await go() };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function brainz(v: Record<string, string>) {
    const tok = cleanToken(v.token);
    if (!tok) return t('Der Token stimmt nicht.');
    try {
      view = { kind: 'ready', data: await scrobbleApi.put({ listenbrainzToken: tok }) };
    } catch (e) {
      return e instanceof ApiError && e.kind === 'server' ? t('Der Token stimmt nicht.') : t('Das hat nicht geklappt.');
    }
  }
  async function lastfm() {
    // Open the tab at the click, fill it when the address is there (a tab opened later would be blocked).
    const tab = window.open('', '_blank');
    try {
      const { authUrl } = await scrobbleApi.lastfmStart();
      opened = true;
      if (tab) tab.location.href = authUrl;
      else location.assign(authUrl);
    } catch {
      tab?.close();
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const pause = (l: ScrobbleLink, on: boolean) => run(() => scrobbleApi.put(l.service === 'lastfm' ? { lastfmEnabled: on } : { listenbrainzEnabled: on }));
  async function unlink(l: ScrobbleLink) {
    if (l.pending > 0 && !(await ask(t('{name} trennen?', { name: name(l.service) }), t('Trennen'), { text: t('Noch nicht gesendete Hörvorgänge ({n}) gehen verloren.', { n: l.pending }) }))) return;
    await run(() => scrobbleApi.unlink(l.service));
  }
  const name = (s: ScrobbleService) => (s === 'lastfm' ? t('Last.fm') : t('ListenBrainz'));
  const line = (l: ScrobbleLink) =>
    [l.username ?? '', l.pending > 0 ? t('{n} warten auf das Senden', { n: l.pending }) : l.lastOkAt ? t('Zuletzt gesendet {when}', { when: noticeAge(l.lastOkAt, Date.now(), t, lang) }) : ''].filter(Boolean).join(' · ');
  function press(b: HTMLElement, l: ScrobbleLink) {
    const s = linkState(l);
    if (s === 'unlinked' || s === 'error') return l.service === 'lastfm' ? void lastfm() : void (token = true);
    openMenu(b, {
      title: name(l.service),
      rows: [
        s === 'active' ? { n: 'pause', label: t('Pausieren'), pick: () => void pause(l, false) } : { n: 'play', label: t('Fortsetzen'), pick: () => void pause(l, true) },
        { n: 'unlink', label: t('Trennen'), warn: true, pick: () => void unlink(l) }
      ]
    });
  }
</script>

{#if view.kind !== 'loading'}
  <Cells title={t('Scrobbeln')}>
    {#if view.kind === 'ready'}
      {#each visibleLinks(view.data.services) as l (l.service)}
        {@const s = linkState(l)}
        <Cell
          n="link"
          title={name(l.service)}
          sub={s === 'error' ? t('Zuletzt gemeldet: {error}', { error: l.lastError ?? '' }) : line(l)}
          badSub={s === 'error'}
          value={s === 'active' ? t('Ein') : s === 'paused' ? t('Pausiert') : t('Verbinden')}
          end={s === 'active' || s === 'paused' ? 'menu' : 'go'}
          onclick={(e) => press(e.currentTarget, l)}
        />
      {/each}
    {:else}<Cell n="reload" title={t('Hat nicht geklappt')} value={t('Nochmal')} onclick={() => void load()} />{/if}
  </Cells>
{/if}
{#if token}
  <Form title={t('ListenBrainz')} ok={t('Verbinden')} save={brainz} close={() => (token = false)} fields={[{ key: 'token', label: t('Token'), type: 'password', placeholder: t('Dein Token von listenbrainz.org/settings') }]} />
{/if}
