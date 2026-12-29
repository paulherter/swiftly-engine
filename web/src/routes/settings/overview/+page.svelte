<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type Overview, type PlayingNow } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import type { RequestRow } from '#lib/api/types';
  import { playingLine } from '#lib/admin-labels';
  import { count } from '#lib/format';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { toast } from '#lib/parts/toast';
  import { href } from '#lib/settings/pages';
  import { watching } from '#lib/settings/values';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import ApproveSheet from '#lib/ui/ApproveSheet.svelte';
  import Art from '#lib/ui/Art.svelte';
  import DeclineSheet from '#lib/ui/DeclineSheet.svelte';
  import { poster } from '#lib/ui/poster';

  let view = $state<Load<Overview>>(loading);
  let waiting = $state<RequestRow[]>([]);
  let channels = $state(0);
  let names = $state<Record<string, string>>({});
  let approving = $state<RequestRow | null>(null);
  let declining = $state<RequestRow | null>(null);

  async function load(quiet = false) {
    if (!quiet) view = loading;
    // A quiet refresh keeps what is on screen when one poll fails.
    const next = await settle(() => admin.overview());
    if (!quiet || next.kind === 'ready') view = next;
    if (next.kind === 'ready') place.values.overview = watching(next.data.playing.length + (next.data.liveTv ?? 0));
    waiting = await admin.pendingRequests().catch(() => waiting);
    // Who asked: read again only when a request names somebody the page does not know yet.
    if (waiting.some((r) => r.userId && !(r.userId in names))) await admin.users().then((u) => (names = Object.fromEntries(u.map((p) => [p.id, p.name]))), () => undefined);
  }
  onMount(() => {
    void load();
    v1.liveInfo().then((l) => (channels = l.channels), () => undefined);
    const timer = setInterval(() => {
      if (!document.hidden) void load(true);
    }, 5000);
    return () => clearInterval(timer);
  });

  const gone = (id: string) => (waiting = waiting.filter((x) => x.id !== id));
  async function approve(r: RequestRow) {
    try {
      await v1.approve(r.id);
      gone(r.id);
      toast(t('Freigegeben'));
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const choose = (b: HTMLElement, r: RequestRow) =>
    openMenu(b, {
      title: r.title,
      rows: [
        { n: 'tick', label: t('Freigeben'), pick: () => void approve(r) },
        { n: 'sliders', label: t('Freigeben mit …'), pick: () => (approving = r) }
      ]
    });

  const two = (n: number) => String(n).padStart(2, '0');
  function clock(ms: number) {
    const s = Math.max(0, Math.floor(ms / 1000));
    const h = Math.floor(s / 3600);
    return h > 0 ? `${h}:${two(Math.floor((s % 3600) / 60))}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`;
  }
  const at = (p: PlayingNow) => (p.runtimeMs ? t('{at} von {n} Min.', { at: clock(p.positionMs), n: Math.max(1, Math.round(p.runtimeMs / 60_000)) }) : clock(p.positionMs)) + (p.paused ? ` · ${t('Pause')}` : '');
  const how = (m: PlayingNow['method']) => (m === 'Transcode' ? t('Umgewandelt') : m === 'DirectStream' ? t('Direct Stream') : t('Direct Play'));
  const where = (p: PlayingNow) => [p.device, p.client, p.ip].filter(Boolean).join(' · ');
  const line = (p: PlayingNow) => [p.title, p.season != null || p.artist ? playingLine(p, t) : ''].filter(Boolean).join(' · ');
  const kind = (r: RequestRow) => (r.kind === 'tv' ? (r.is4k ? t('Serie in 4K') : t('Serie')) : r.is4k ? t('Film in 4K') : t('Film'));
</script>

{#if approving}<ApproveSheet request={approving} done={(row) => gone(row.id)} close={() => (approving = null)} />{/if}
{#if declining}<DeclineSheet request={declining} done={(row) => gone(row.id)} close={() => (declining = null)} />{/if}

<Wait {view} again={() => void load()}>
  {#snippet children(o)}
    <Cells title={t('Schauen gerade')}>
      {#each o.playing as p (p.id)}
        <Cell title={line(p)} sub={`${p.user} · ${at(p)}`} value={how(p.method)} class="now">
          {#snippet head()}<span class="s-wide-p s-c"><Art has={!!p.imageTag} id={p.itemId} kind={p.season == null && p.hasBackdrop ? 'backdrop' : 'primary'} width={240} symbol="film" /></span>{/snippet}
          <small class="wide">{where(p)}</small><small class="slim">{how(p.method)} · {p.device}</small>
        </Cell>
      {:else}{#if !o.liveTv}<Cell tone="nix" title={t('Gerade schaut niemand')} />{/if}{/each}
      {#if o.liveTv}<Cell n="livetv" title={t('Live TV')} value={watching(o.liveTv)} />{/if}
    </Cells>
    <Cells title={t('Wartet auf dich')}>
      {#each waiting as r (r.id)}
        <Cell title={r.title} sub={[kind(r), r.userId && names[r.userId] ? t('Von {name}', { name: names[r.userId] }) : ''].filter(Boolean).join(' · ')}>
          {#snippet head()}<span class="s-mini-p s-c" use:poster={r.poster}></span>{/snippet}
          {#snippet tail()}
            <span class="pair">
              <button type="button" class="s-b" aria-label={t('{name} ablehnen', { name: r.title })} onclick={() => (declining = r)}><Sign n="close" /></button>
              <button type="button" class="s-b s-yes" aria-haspopup="menu" aria-label={t('{name} freigeben', { name: r.title })} onclick={(e) => choose(e.currentTarget, r)}><Sign n="tick" /></button>
            </span>
          {/snippet}
        </Cell>
      {:else}<Cell tone="nix" title={t('Nichts offen')} />{/each}
    </Cells>
    <Cells title={t('Auf dem Server')}>
      <Cell n="movies" title={t('Filme')} value={count(o.counts.movies)} />
      <Cell n="series" title={t('Serien')} value={count(o.counts.series)} />
      <Cell n="livetv" title={t('Sender')} value={count(channels)} />
    </Cells>
    <Cells><Cell n="hist" title={t('Aktivität')} end="go" href={href('overview/activity')} /></Cells>
  {/snippet}
</Wait>

<style>
  .pair {
    display: flex;
    flex: none;
  }

  .slim {
    display: none;
  }

  @media (max-width: 759px) {
    :global(.now > .s-cv),
    .wide {
      display: none;
    }

    .slim {
      display: block;
    }
  }
</style>
