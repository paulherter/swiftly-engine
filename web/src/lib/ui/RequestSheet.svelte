<script lang="ts">
  import { onMount } from 'svelte';
  import { v1 } from '../api/client';
  import { numberOf, type ErrorNumber } from '../api/core';
  import { ALREADY_REQUESTED } from '../api/error-text';
  import type { ArrOption } from '../api/requests';
  import type { DiscoverCard, DiscoverDetail, RequestRights, RequestRow } from '../api/types';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import ErrorCode from '../parts/ErrorCode.svelte';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { askNow, askError, askWord, firstOpen, isOpen, seasonPicks, serversFor, standardWords } from '../requests';
  import { loading, settle, type Load } from '../state/load';
  import PickRow from './PickRow.svelte';
  import SeasonRows from './SeasonRows.svelte';

  // Asking for a title: the seasons of a series, 4K, quality and folder, each only for those who may choose it. `done` gets the request.
  let { card, detail: known, first = [], done, late, close }: { card: DiscoverCard; detail?: DiscoverDetail; /** the season one comes from: ticked at first when it can be asked for */ first?: number[]; done: (row: RequestRow) => void; /** somebody else was faster: what is behind the sheet is old */ late?: () => void; close: () => void } = $props();
  type Data = { d: DiscoverDetail; rights: RequestRights | null; servers: ArrOption[] };
  let view = $state<Load<Data>>(loading);
  let picked = $state<number[]>([]);
  let is4k = $state(false);
  let profile = $state<number | null>(null);
  let root = $state<string | null>(null);
  let sending = $state(false);
  let problem = $state('');
  let number = $state<ErrorNumber>();

  async function load() {
    view = loading;
    view = await settle(async () => {
      const [d, rights] = await Promise.all([known ?? v1.discoverDetail(card.kind, card.tmdbId), v1.rights().catch(() => null)]);
      return { d, rights, servers: rights?.manage ? await v1.arrOptions(card).catch(() => []) : [] };
    });
    if (view.kind !== 'ready') return;
    const l = seasonPicks(view.data.d);
    const from = first.filter((n) => l.some((s) => s.number === n && isOpen(s)));
    picked = from.length ? from : firstOpen(l);
  }
  onMount(() => void load());

  const data = $derived(view.kind === 'ready' ? view.data : null);
  const list = $derived(data ? seasonPicks(data.d) : []);
  // The admin's switch "no single seasons": the whole series is asked for.
  const whole = $derived(card.kind === 'tv' && (list.length === 0 || data?.d.options?.partialSeasons === false));
  const service = $derived(data ? serversFor({ kind: card.kind, is4k }, data.servers)[0] : undefined);
  const usual = $derived(standardWords(service));
  const may4k = $derived(!!data?.rights?.request4k && (data.servers.length === 0 || serversFor({ kind: card.kind, is4k: true }, data.servers).length > 0));
  const ready = $derived(!!data && !sending && (card.kind === 'movie' || whole || picked.length > 0));

  async function send() {
    if (!ready) return;
    sending = true;
    problem = '';
    number = undefined;
    try {
      done(await v1.request(card.kind, card.tmdbId, card.kind === 'tv' && !whole ? picked : undefined, { ...(is4k ? { is4k } : {}), ...(profile !== null ? { profileId: profile } : {}), ...(root ? { rootFolder: root } : {}) }));
      close();
    } catch (e) {
      problem = askError(e);
      number = numberOf(e);
      if (number?.id === ALREADY_REQUESTED) late?.();
      sending = false;
    }
  }
</script>

<Sheet title={card.kind === 'tv' && !whole ? t('Welche Staffeln?') : t('{title} anfragen', { title: card.title })} {close}>
  {#if view.kind === 'loading'}
    <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
  {:else if view.kind === 'offline' || view.kind === 'error'}
    <p class="s-say" role="alert">{view.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : view.message}</p>
    <div class="again"><Btn kind="side" compact n="reload" onclick={load}>{t('Nochmal versuchen')}</Btn></div>
  {:else}
    {#if data?.d.waitsForService}<p class="s-say">{card.kind === 'tv' ? t('Der Server kann noch keine Serien holen. Deine Anfrage bleibt gespeichert und geht los, sobald er es kann.') : t('Der Server kann noch keine Filme holen. Deine Anfrage bleibt gespeichert und geht los, sobald er es kann.')}</p>{/if}
    {#if whole}<p class="s-say">{t('Die ganze Serie wird angefragt.')}</p>{:else}<SeasonRows {list} bind:picked />{/if}
    {#if may4k}<Row kind="switch" title={t('In 4K')} on={is4k} onclick={() => ((is4k = !is4k), (profile = null), (root = null))} />{/if}
    {#if service?.profiles.length}<PickRow title={t('Qualität')} value={profile} list={[[null, usual.profile], ...service.profiles.map((p): [number, string] => [p.id, p.name])]} change={(v) => (profile = v)} />{/if}
    {#if service?.rootFolders.length}<PickRow title={t('Ordner')} value={root} list={[[null, usual.root], ...service.rootFolders.map((r): [string, string] => [r.path, r.path])]} change={(v) => (root = v)} />{/if}
    {#if problem}<p class="s-say bad" role="alert">{problem}</p><ErrorCode {number} />{/if}
  {/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={sending} disabled={!ready} onclick={send}>{whole || card.kind === 'movie' ? askNow() : askWord(picked)}</button>
  {/snippet}
</Sheet>

<style>
  .wait {
    display: grid;
    gap: var(--p-12);
    padding: var(--p-4) var(--p-20) var(--p-20);
  }

  .wait span {
    height: var(--p-32);
  }

  .again {
    display: grid;
    padding: var(--p-4) var(--p-20) var(--p-20);
  }

  .bad {
    color: var(--color-status-error);
  }
</style>
