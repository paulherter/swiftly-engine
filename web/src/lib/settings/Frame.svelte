<script lang="ts">
  // One place for all settings: the areas on the left, the page on the right; on a phone one after the other.
  // A wide window shows them as the window of the Mac app, 860 x 640 in its scale (757 x 563 on the screen): its rows are the ones of `.s-win` in parts.css.
  import { setContext, untrack, type Snippet } from 'svelte';
  import { v1 } from '#lib/api/client';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Face from '#lib/parts/Face.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Round from '#lib/parts/Round.svelte';
  import State from '#lib/parts/State.svelte';
  import { goto, shut as close } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { mine } from '#lib/settings/mine.svelte';
  import Hub from '#lib/settings/Hub.svelte';
  import { findRows, href, pageOf, visiblePages, type Found } from '#lib/settings/pages';
  import { loadValues } from '#lib/settings/values';
  import { place } from '#lib/settings/place.svelte';
  import { features } from '#lib/state/features.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { session } from '#lib/state/session.svelte';

  let { children }: { children: Snippet } = $props();
  const admin = $derived(session.user?.isAdmin === true);
  const route = $derived(here.at?.id ?? '');
  const depth = (id: string) => id.split('/').length - 2;
  const none = $derived(route === '/settings');
  const known = $derived(pageOf(route));
  // Without the right for a page it is not even mounted, so no call is sent that the server would refuse.
  const allowed = $derived(none || visiblePages().some((p) => p.path === known?.path));

  const wide = $derived(here.wide);
  setContext('s-win', () => here.wide);
  const deep = $derived(depth(route) > 1 || !wide);
  const title = $derived(place.title ?? (known && known.path === route.slice('/settings/'.length) ? known.title : ''));

  const open = (path: string, replace = false) => {
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto(href(path), { replace });
  };
  $effect(() => {
    if (!allowed) open('', true);
    else if (none && wide) open('account', true);
  });

  let server = $state<{ name: string; version: string } | null>(null);
  $effect(() => {
    void features.refresh();
    void musicFlag.refresh();
    v1.system().then((s) => (server = s), () => undefined);
  });

  $effect(() => untrack(() => void mine.load()));
  $effect(() => {
    if (admin) untrack(loadValues);
  });
  $effect(() => {
    const off = mine.data?.subtitleMode === 'None' ? t('Aus') : '';
    untrack(() => (place.values.subtitles = off));
  });

  // The side a page comes from on a phone. The first one is simply there: it comes with the settings. In the window nothing moves.
  const way = $derived(wide || !here.from ? '' : depth(route) < depth(here.from) ? 'pop' : 'push');
  const hash = $derived(here.at?.url.hash ?? '');
  const back = () => open(hash.replace(/^#\/settings\/?|\?.*$/g, '').split('/').slice(0, -1).join('/'));
  let q = $state('');
  const hits = $derived(findRows(q));
  /** A row that was searched for lights up once its page has drawn it. */
  async function found(f: Found) {
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    await goto(href(f.path));
    if (!f.row) return;
    for (let i = 0; i < 40; i++) {
      const cell = [...document.querySelectorAll<HTMLElement>('.pg .s-cell')].find((c) => c.querySelector('.s-ct > b')?.textContent === f.title);
      if (cell) {
        cell.scrollIntoView({ block: 'center' });
        cell.classList.add('s-found');
        return;
      }
      await new Promise((r) => setTimeout(r, 50));
    }
  }
  function key(e: KeyboardEvent) {
    if (e.key !== 'Escape' || e.defaultPrevented || here.leaving || document.querySelector('dialog[open], .s-menu')) return;
    if (q) q = '';
    else if (here.unsaved) return;
    else if (none || wide) close();
    else back();
  }

  // The page runs under its head into a blur, as soon as it is scrolled.
  let scroller: HTMLElement | undefined = $state();
  let veil = $state(0);
  $effect(() => {
    void here.at?.key;
    untrack(() => {
      if (scroller) scroller.scrollTop = 0;
      veil = 0;
    });
  });
  const pages = $derived(visiblePages());
  const lit = (path: string) => wide && known?.path.split('/')[0] === path;

  // The chosen row is in sight, also when its page was opened by address.
  let list: HTMLElement | undefined = $state();
  $effect(() => {
    void [known?.path, pages.length, wide];
    const row = list?.querySelector('.s-sel')?.getBoundingClientRect();
    if (!list || !row) return;
    const box = list.getBoundingClientRect();
    if (row.top < box.top || row.bottom > box.bottom - 20) list.scrollTop += row.top - box.top - (box.height - row.height) / 2;
  });
</script>

<svelte:window onkeydown={key} />
<svelte:head><title>{title || t('Einstellungen')} · Swiftly</title></svelte:head>

{#snippet rows(server: boolean)}
  {#each pages.filter((p) => p.n && !!p.server === server) as p (p.path)}
    <Cell n={p.n} title={p.title} value={wide ? undefined : place.values[p.path]} href={href(p.path)} end={wide ? undefined : 'go'} class={lit(p.path) ? 's-sel' : ''} />
  {/each}
{/snippet}

{#snippet top()}
  <h1>{t('Einstellungen')}</h1>
  <Field n="mag" type="search" label={t('Einstellungen durchsuchen')} placeholder={wide ? t('Suchen') : undefined} bind:value={q} />
{/snippet}

<div class="place s-full" class:s-win={wide}>
  {#if wide || none}
    <nav class="lst" aria-label={t('Einstellungen')}>
      {#if wide}{@render top()}{/if}
      <div class="scroll" bind:this={list}>
        <div class="lin">
          {#if !wide}{@render top()}{/if}
          {#if q.trim()}
            {#if hits.length}
              <Cells>{#each hits as f (f.path + f.title)}<Cell title={f.title} sub={f.sub} end={wide ? undefined : 'go'} verb="" onclick={() => void found(f)} />{/each}</Cells>
            {:else}<State n="mag" title={t('Nichts gefunden')} />{/if}
          {:else}
            {#if !wide}
              <Cells>
                <Cell class="me" title={session.user?.name ?? ''} sub={admin ? t('Administrator') : place.server || server?.name} href={href('account')} end="go">
                  {#snippet head()}<Face name={session.user?.name ?? '?'} id={session.user?.id} picture={session.hasAvatar} size={56} />{/snippet}
                  {#if admin && server}<small>{place.server || server.name}</small>{/if}
                </Cell>
              </Cells>
            {/if}
            <Cells title={t('Für mich')}>
              {#if wide}<Cell n="person" title={t('Konto')} href={href('account')} class={lit('account') ? 's-sel' : ''} />{/if}
              {@render rows(false)}
            </Cells>
            {#if admin}<Cells title={t('Server')}>{@render rows(true)}</Cells>{/if}
            {#if server}<p class="vers">{#if wide}<b>{place.server || server.name}</b>{/if}Swiftly Engine {server.version}</p>{/if}
          {/if}
        </div>
      </div>
    </nav>
  {/if}
  {#if !none && allowed}
    <div class="pg" style={`--pv: ${veil}`}>
      <div class="scroll" bind:this={scroller} onscroll={() => (veil = Math.min(1, (scroller?.scrollTop ?? 0) / 30))}>
        {#key here.at?.key}
          <main class="site {way}" class:deep class:old={known?.old}>
            {@render children()}
            {#if known?.old && !deep}<Hub path={known.path} />{/if}
          </main>
        {/key}
      </div>
      {#if wide}
        <header class="headrow">
          {#if deep}<Round n="left" label={t('Zurück')} onclick={back} />{/if}
          <h1>{title}</h1>
        </header>
      {:else}
        <div class="s-veil" aria-hidden="true"><i></i><i></i></div>
        <div class="headrow">
          <Round n="left" label={t('Zurück')} onclick={back} />
          <b>{known?.old ? '' : title}</b>
          <i></i>
        </div>
      {/if}
    </div>
  {/if}
  {#if wide || none}<div class="shut"><Round n="close" label={t('Einstellungen schließen')} onclick={close} /></div>{/if}
</div>

<style>
  .place {
    --m: var(--p-20);
    --h-top: var(--p-44);
    position: fixed;
    inset: 0;
    overflow: hidden;
    background: var(--color-surface-base);
  }

  .lst,
  .pg {
    position: absolute;
    inset: 0;
  }

  .scroll {
    position: absolute;
    inset: 0;
    overflow: hidden auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
  }

  .lin {
    display: grid;
    align-content: start;
    gap: var(--p-28);
    padding: calc(var(--p-22) + env(safe-area-inset-top)) var(--m) var(--p-60);
  }

  .lin h1 {
    margin: 0 0 calc(-1 * var(--p-6));
    font-size: var(--p-28);
    font-weight: 700;
    line-height: var(--p-32);
    letter-spacing: -0.4px;
  }

  .lin :global(.s-field) {
    --r: var(--r-l);
    --s: var(--p-18);
    height: var(--p-44);
    margin-block: calc(-1 * var(--p-8));
    font-size: var(--p-15);
  }

  .lin :global(.me) {
    min-height: var(--p-88);
    gap: var(--p-14);
    padding: var(--p-16) var(--p-18);
  }

  .lin :global(.me .s-cn) {
    width: var(--p-56);
  }

  .lin :global(.me b) {
    font-size: var(--p-17);
    line-height: var(--p-21);
    letter-spacing: 0.02px;
  }

  .vers {
    margin: calc(-1 * var(--p-12)) 0 0;
    text-align: center;
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .site {
    display: grid;
    align-content: start;
    gap: var(--p-28);
    padding: calc(var(--p-80) + env(safe-area-inset-top)) var(--m) var(--p-60);
  }

  .site > :global(:not(dialog)) {
    min-width: 0;
  }

  .site.old {
    display: block;
  }

  .headrow {
    position: absolute;
    z-index: 3;
    inset: calc(var(--p-16) + env(safe-area-inset-top)) var(--m) auto;
    display: grid;
    grid-template-columns: var(--p-44) 1fr var(--p-44);
    align-items: center;
    gap: var(--p-12);
    height: var(--p-44);
    pointer-events: none;
  }

  .headrow > :global(*) {
    pointer-events: auto;
  }

  .headrow b {
    overflow: hidden;
    text-align: center;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--p-17);
    font-weight: 600;
    line-height: var(--p-21);
  }

  .shut {
    position: absolute;
    z-index: 4;
    top: calc(var(--p-16) + env(safe-area-inset-top));
    right: var(--m);
  }

  .site.push {
    animation: push var(--time-standard) var(--ease-spring);
  }

  .site.pop {
    animation: pop var(--time-standard) var(--ease-spring);
  }

  @keyframes push {
    from {
      opacity: 0;
      transform: translateX(28px);
    }
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateX(-28px);
    }
  }

  /* ---- the window ---- */
  .s-win {
    --r: var(--r-area);
    --h-top: var(--p-30);
    --head: var(--p-56);
    --side: var(--p-212);

    inset: 0;
    width: min(var(--p-860), 100% - 2 * var(--p-16));
    height: min(var(--p-640), 100% - 2 * var(--p-16));
    margin: auto;
    border-radius: var(--r);
    background: var(--color-surface-window);
  }

  /* Not the class `s-c`: Safari cuts that corner with a clip, and a clip ends what the glass inside it can blur. */
  @supports (corner-shape: superellipse(1.78)) {
    .s-win {
      border-radius: calc(var(--r) * 1.58);
      corner-shape: superellipse(1.78);
    }
  }

  .s-win .lst {
    right: auto;
    width: var(--side);
    display: flex;
    flex-direction: column;
    background: var(--color-surface-window-side);
  }

  .s-win .lst > * {
    flex: none;
  }

  .s-win .lst > h1 {
    height: var(--head);
    margin: 0;
    padding: 0 var(--p-22);
    font-size: var(--p-15);
    font-weight: 700;
    line-height: var(--head);
  }

  .s-win .lst > :global(.s-field) {
    --r: var(--r-seg);
    --s: var(--p-16);

    height: var(--p-32);
    margin: 0 var(--p-10) var(--p-12);
    padding: 0 var(--p-10);
    gap: var(--p-8);
    font-size: var(--p-13);
    background: var(--white-8);
  }

  .s-win .lst > .scroll {
    position: relative;
    flex: 1;
    min-height: 0;
  }

  .s-win .lin {
    gap: var(--p-14);
    padding: 0 var(--p-10) var(--p-16);
  }

  .s-win .vers {
    margin: 0;
    padding: 0 var(--p-12);
    text-align: left;
    font-size: var(--p-12);
    overflow-wrap: anywhere;
  }

  .s-win .vers b {
    display: block;
    font-weight: 500;
    color: var(--color-text-secondary);
  }

  .s-win .pg {
    left: var(--side);
  }

  .s-win .pg > .scroll {
    top: var(--head);
  }

  .s-win .site {
    gap: var(--p-22);
    padding: var(--p-6) var(--p-24) var(--p-28);
  }

  /* The page as it was (music): the window says its name. */
  .s-win .site.old {
    --color-surface-group: var(--color-surface-window-group);
    --color-surface-control: var(--color-surface-pressed);
  }

  .s-win .site.old :global(.pg-head:not(:has(> :nth-child(2)))) {
    display: none;
  }

  .s-win .headrow {
    inset: 0 var(--p-56) auto var(--p-24);
    display: flex;
    gap: var(--p-10);
    height: var(--head);
  }

  .s-win .headrow :global(.s-round) {
    margin-left: calc(-1 * var(--p-4));
  }

  .s-win .headrow h1 {
    flex: 1;
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--p-17);
    font-weight: 700;
    line-height: var(--p-21);
    letter-spacing: -0.17px;
  }

  .s-win .shut {
    top: var(--p-13);
    right: var(--p-14);
  }

  @media (prefers-reduced-motion: reduce) {
    .site.push,
    .site.pop {
      animation: s-fade 0.14s ease-out;
    }
  }
</style>
