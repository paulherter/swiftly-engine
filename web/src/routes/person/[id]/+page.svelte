<script lang="ts">
  import { page } from '$app/state';
  import Sign from '#lib/parts/Sign.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';
  import Tile from '#lib/ui/Tile.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import { plain, stands } from '#lib/state/ground.svelte';
  import { v1, imageUrl } from '#lib/api/client';
  import type { DiscoverCard, Item, PersonDetail } from '#lib/api/types';
  import { filmsOf, newestFirst, notHere, sameName, shareTitle } from '#lib/outside-person';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import { lang, t } from '#lib/i18n';

  let view = $state<Load<PersonDetail>>(loading);
  // Until the title is there the colour one comes from stays; then the page of the title says its own.
  stands(() => (view.kind === 'loading' || view.kind === 'ready' ? undefined : plain));
  let photo = $state<'wait' | 'in' | 'none'>('wait');
  const id = $derived(page.params.id ?? '');

  async function load() {
    const i = id;
    view = loading;
    photo = 'wait';
    const r = await settle(() => v1.person(i));
    if (i === id) view = r;
  }
  $effect(() => {
    void id;
    void load();
  });
  // The titles that are not here, for who may ask for them; the page never waits for them. Without a number (NFO file) the
  // person is looked up by name, and only somebody who shares a title with the one here counts.
  let away = $state<DiscoverCard[]>([]);
  async function outside(p: PersonDetail): Promise<DiscoverCard[]> {
    if (!requestsFlag.enabled || !(await v1.rights()).request) return [];
    const named = p.tmdbId ? [] : (await v1.discoverSearch(p.name)).people.filter((x) => sameName(x.name, p.name));
    const number = p.tmdbId ?? (named.length === 1 ? named[0].id : 0);
    if (!number) return [];
    const films = filmsOf(await v1.discoverPerson(number));
    return p.tmdbId || shareTitle(p.credits, films) ? notHere(films, p.credits) : [];
  }
  $effect(() => {
    away = [];
    if (view.kind !== 'ready') return;
    const p = view.data;
    void outside(p).then((l) => p.id === id && (away = l), () => {});
  });
  // "3 Filme · 1 Serie"
  const facts = (c: Item[]) => {
    const films = c.filter((i) => i.kind === 'movie').length;
    const shows = c.filter((i) => i.kind === 'series').length;
    return [films ? t(films === 1 ? '{n} Film' : '{n} Filme', { n: films }) : '', shows ? t(shows === 1 ? '{n} Serie' : '{n} Serien', { n: shows }) : ''].filter(Boolean).join(' · ');
  };
  const born = (ms?: number) => (ms ? t('Geboren am {date}', { date: new Intl.DateTimeFormat(lang, { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(ms)) }) : '');
  // The light at the top takes the hue of the photo, else of the newest title.
  const light = (p: PersonDetail) => {
    if (p.imageTag && photo !== 'none') return { id: p.id, rev: p.imageTag };
    const first = newestFirst(p.credits).find((i) => i.images?.primary ?? i.image);
    return first ? { id: first.id, rev: first.rev } : null;
  };
</script>

<svelte:head><title>{view.kind === 'ready' ? `${view.data.name} · ` : ''}Swiftly</title></svelte:head>

{#if view.kind === 'ready'}
  {@const p = view.data}
  <TitlePage name={p.name} meta={facts(p.credits)} more={born(p.birthDate)} picture={null} light={light(p)} text={p.overview}>
    {#snippet face()}
      <Sign n="person" />
      {#if p.imageTag && photo !== 'none'}<img class:in={photo === 'in'} src={imageUrl(p.id, 'primary', 320, p.imageTag)} alt="" decoding="async" onload={() => (photo = 'in')} onerror={() => (photo = 'none')} />{/if}
    {/snippet}
    {#if p.credits.length}
      <Rail title={t('Auf deinem Server')}>{#each newestFirst(p.credits) as i (i.id)}<Tile item={i} />{/each}</Rail>
    {/if}
    {#if away.length}
      <Rail title={t('Nicht auf deinem Server')}>{#each away as c (`${c.kind}${c.tmdbId}`)}<OutTile title={c} request={c.request} />{/each}</Rail>
    {/if}
  </TitlePage>
{:else}
  <div class="content pad-top">
    <StateView state={view} retry={load}>
      {#snippet skeleton()}
        <span class="s-face sk round"></span>
        <div class="sk name"></div>
        <div class="sk line"></div>
      {/snippet}
    </StateView>
  </div>
{/if}

<style>
  .round {
    --f: var(--p-140);
  }

  .name {
    width: var(--p-260);
    max-width: 100%;
    height: var(--p-28);
    margin-top: var(--p-20);
  }

  .line {
    width: var(--p-140);
    height: var(--p-12);
    margin-top: var(--p-12);
  }
</style>
