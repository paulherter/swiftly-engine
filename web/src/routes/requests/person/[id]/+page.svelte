<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import { posterUrl, v1 } from '#lib/api/client';
  import type { DiscoverCard, PersonFilms } from '#lib/api/types';
  import { lang, t } from '#lib/i18n';
  import { tonesOf } from '#lib/image-tone';
  import { filmsOf, sameName, shareTitle } from '#lib/outside-person';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import TitlePage from '#lib/title/TitlePage.svelte';
  import OutTile from '#lib/ui/OutTile.svelte';
  import Rail from '#lib/ui/Rail.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // A person who is in no file here: who, and their titles to ask for. Whoever is in the library too has their page there.
  let view = $state<Load<PersonFilms> | { kind: 'off' }>(loading);
  let photo = $state<string | null>(null);
  let hue = $state<number | null>(null);
  const id = $derived(Number(page.params.id));

  /** Their page in the library: by the number, or by name and a title in common when the one there has none (NFO file). */
  async function inLibrary(p: PersonFilms): Promise<string> {
    const found = (await v1.search(p.person.name).catch(() => null))?.people ?? [];
    const sure = found.find((x) => x.tmdbId === p.person.id);
    if (sure) return sure.id;
    const maybe = found.filter((x) => !x.tmdbId && sameName(x.name, p.person.name));
    if (maybe.length !== 1) return '';
    const there = await v1.person(maybe[0].id).catch(() => null);
    return there && shareTitle(there.credits, filmsOf(p)) ? there.id : '';
  }
  async function fetchAll(): Promise<{ films: PersonFilms; there: string } | 'off'> {
    await requestsFlag.refresh();
    if (!requestsFlag.enabled || !(await v1.rights()).request) return 'off';
    const films = await v1.discoverPerson(id);
    return { films, there: await inLibrary(films) };
  }
  async function load() {
    const was = id;
    view = loading;
    photo = null;
    hue = null;
    const r = await settle(fetchAll);
    if (was !== id) return;
    if (r.kind !== 'ready') view = r;
    else if (r.data === 'off') view = { kind: 'off' };
    else if (r.data.there) await goto(resolve('/person/[id]', { id: r.data.there }), { replace: true });
    else {
      view = { kind: 'ready', data: r.data.films };
      const path = r.data.films.person.profile;
      const url = path ? await posterUrl(path, 'person') : null;
      const light = url ? await tonesOf(url) : [];
      if (was === id) [photo, hue] = [url, light[0] ?? null];
    }
  }
  $effect(() => {
    void id;
    void load();
  });
  const born = (day?: string | null) => (day && !Number.isNaN(Date.parse(day)) ? t('Geboren am {date}', { date: new Intl.DateTimeFormat(lang, { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(day)) }) : '');
</script>

<svelte:head><title>{view.kind === 'ready' ? `${view.data.person.name} · ` : ''}Swiftly</title></svelte:head>

{#snippet rail(title: string, list: DiscoverCard[])}
  {#if list.length}<Rail {title}>{#each list as c (`${c.kind}${c.tmdbId}`)}<OutTile title={c} here={c.inLibrary} request={c.request} />{/each}</Rail>{/if}
{/snippet}

{#if view.kind === 'ready'}
  {@const p = view.data.person}
  {@const films = filmsOf(view.data)}
  <TitlePage name={p.name} meta={born(p.birthday)} picture={null} light={hue === null ? null : { hue }} text={p.biography ?? ''}>
    {#snippet face()}
      <Sign n="person" />
      {#if photo}<img class="in" src={photo} alt="" decoding="async" />{/if}
    {/snippet}
    {@render rail(t('Auf deinem Server'), films.filter((c) => c.inLibrary))}
    {@render rail(t('Nicht auf deinem Server'), films.filter((c) => !c.inLibrary))}
  </TitlePage>
{:else if view.kind === 'off'}
  <div class="mid"><State n="requests" title={t('Anfragen sind aus')} text={t('Ein Verwalter kann sie einschalten.')} /></div>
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
  .mid {
    display: grid;
    min-height: 100dvh;
    place-content: center;
  }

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
