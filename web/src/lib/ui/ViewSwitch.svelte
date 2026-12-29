<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { resolve } from '$app/paths';
  import { onMount } from 'svelte';
  import { v1 } from '#lib/api/client';
  import type { Library } from '#lib/api/types';
  import { section } from '#lib/state/section.svelte';
  import type { MenuRow } from '#lib/parts/Menu.svelte';
  import { offeredAreas, type Area } from '#lib/library-rules';
  import { t } from '../i18n';

  // The title of a library page with its menu, as in the Player (Sources/Shared/MainView.swift `libraryTitle`): Filme or
  // Serien, whichever the way here went through, and Sammlungen / Wiedergabelisten once there is something in them.
  // Several libraries of one kind follow below a line.
  // `entries` turns it into the same title menu for another area (the music pages: Musik, Künstler, Alben); without it the video areas show.
  type Entry = { id: string; label: string; href: string };
  type Props = { current: Area | string; entries?: Entry[]; libraries?: Library[]; libraryId?: string; onlibrary?: (id: string | undefined) => void; /** what else the page can do, at the end of the menu */ more?: MenuRow[] };
  let { current, entries, libraries = [], libraryId, onlibrary, more = [] }: Props = $props();
  let counts = $state({ collections: 0, playlists: 0 });
  const name = (a: Area) => ({ movies: t('Filme'), series: t('Serien'), collections: t('Sammlungen'), playlists: t('Wiedergabelisten') })[a];
  const href = (a: Area) => (a === 'movies' ? resolve('/library/[kind]', { kind: 'movies' }) : a === 'series' ? resolve('/library/[kind]', { kind: 'series' }) : a === 'collections' ? resolve('/collections') : resolve('/playlists'));
  const areas = $derived(entries ? [] : offeredAreas(current === 'movies' || current === 'series' ? current : section.kind || 'movies', { collections: current === 'collections' ? 1 : counts.collections, playlists: current === 'playlists' ? 1 : counts.playlists }));
  const label = $derived(entries ? (entries.find((e) => e.id === current)?.label ?? '') : name(current as Area));

  onMount(() => {
    if (entries) return;
    v1.items({ kind: 'collection', recursive: true, limit: 1 }).then((p) => (counts.collections = p.total), () => {});
    v1.playlists().then((l) => (counts.playlists = l.filter((x) => x.media === 'video').length), () => {});
  });
  const rows = $derived<MenuRow[]>([
    ...(entries ?? areas.map((a) => ({ id: a as string, label: name(a), href: href(a) }))).map((e) => ({
      label: e.label,
      on: e.id === current && !libraryId,
      href: e.id === current ? undefined : e.href,
      pick: e.id === current ? () => onlibrary?.(undefined) : undefined
    })),
    ...(libraries.length > 1 ? (['line'] as const) : []),
    ...(libraries.length > 1 ? libraries.map((l) => ({ label: l.name, on: l.id === libraryId, pick: () => onlibrary?.(l.id) })) : []),
    ...(more.length ? (['line'] as const) : []),
    ...more
  ]);
  const shown = $derived(libraries.find((l) => l.id === libraryId)?.name ?? label);
</script>

<h1 class="libtitle">
  <button type="button" aria-haspopup="menu" aria-expanded="false" aria-label="{shown}, {t('Ansicht wechseln')}" onclick={(e) => openMenu(e.currentTarget, { title: t('Bereich'), rows })}><span>{shown}</span><Sign n="down" s={16} /></button>
</h1>

<style>
  span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  button {
    display: flex;
    max-width: 100%;
    align-items: center;
    gap: var(--p-8);
    font: inherit;
    letter-spacing: inherit;
    color: inherit;
  }

  button :global(.s-g) {
    margin-top: var(--p-8);
  }
</style>
