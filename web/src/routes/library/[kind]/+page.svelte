<script lang="ts">
  import { page } from '$app/state';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import Shelf from '#lib/ui/Shelf.svelte';
  import ViewSwitch from '#lib/ui/ViewSwitch.svelte';
  import { genreSearch } from '#lib/library-genre';
  import { queryParam } from '#lib/format';
  import { v1 } from '#lib/api/client';
  import type { Library } from '#lib/api/types';
  import { section } from '#lib/state/section.svelte';
  import { t } from '#lib/i18n';

  const area = $derived(page.params.kind === 'series' ? ('series' as const) : ('movies' as const));
  const kind = $derived(area === 'movies' ? ('movie' as const) : ('series' as const));
  $effect(() => void (section.kind = area));

  // The libraries of this kind stand in the menu of the title, when there is more than one.
  let libs = $state<Library[]>([]);
  let pick = $state<{ area: string; id: string | undefined }>({ area: '', id: undefined });
  const own = $derived(libs.filter((l) => l.kind === (area === 'movies' ? 'movies' : 'shows')));
  const libraryId = $derived(pick.area === area && own.some((l) => l.id === pick.id) ? pick.id : undefined);
  $effect(() => {
    v1.libraries().then((l) => (libs = l), () => {});
  });

  // The picked genre lives in the address (?genre=).
  const genre = $derived(queryParam(page.url, 'genre'));
  const ongenre = (name: string) => void goto(`${resolve('/library/[kind]', { kind: area })}${genreSearch(name)}`, { replace: true, reset: false });
</script>

<svelte:head><title>{area === 'movies' ? t('Filme') : t('Serien')} · Swiftly</title></svelte:head>

<Shelf base={{ kind, libraryId, recursive: true }} genresOf={{ kind, libraryId }} {genre} {ongenre}>
  {#snippet title()}
    <ViewSwitch current={area} libraries={own} {libraryId} onlibrary={(id) => (pick = { area, id })} />
  {/snippet}
</Shelf>
