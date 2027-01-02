<script lang="ts">
  import NoticeBell from '#lib/ui/NoticeBell.svelte';
  import { page } from '$app/state';
  import { resolve } from '$app/paths';
  import { goto, afterNavigate } from '$app/navigation';
  import { session } from '../state/session.svelte';
  import { lang, t } from '../i18n';
  import { appName, appPlace } from '../links';
  import { queryParam } from '../format';
  import { search } from '../state/search.svelte';
  import { userImageUrl, v1 } from '../api/client';
  import { requestsFlag } from '../state/requests.svelte';
  import { issueRights } from '../state/issues.svelte';
  import { issuesAny } from '../issues';
  import { liveFlag } from '../state/livetv.svelte';
  import { musicFlag } from '../state/music.svelte';
  import { photosFlag } from '../state/photos.svelte';
  import { booksFlag } from '../state/books.svelte';
  import { onMount } from 'svelte';
  import Ground from './Ground.svelte';
  import SideNav from './SideNav.svelte';
  import ProductSwitch from './ProductSwitch.svelte';
  import Round from '../parts/Round.svelte';
  import Sign from '../parts/Sign.svelte';
  import { openMenu, closeMenu } from '../parts/menu';
  import type { MenuRow } from '../parts/Menu.svelte';
  import { ask } from '../parts/ask';
  import { share } from '../parts/share';
  import { frame } from '../state/frame.svelte';
  import { inMusic, isOn, navRows, type NavRow, onTitle, searchHref } from '../nav.svelte';
  onMount(() => {
    void requestsFlag.refresh();
    void issueRights.load();
    void liveFlag.refresh();
    void musicFlag.refresh();
    void photosFlag.refresh();
    void booksFlag.refresh();
  });
  const music = $derived(inMusic());
  // A title page carries a way back instead of the search field (the search is one button away).
  const onDetail = $derived(['/item/[id]', '/music/album/[id]', '/music/artist/[id]', '/music/playlist/[id]', '/music/mix/[id]', '/music/liked', '/music/charts', '/music/requests/artist/[id]', '/music/requests/album/[id]', '/playlist/[id]', '/collection/[id]', '/person/[id]', '/requests/person/[id]', '/issues'].includes(page.route.id ?? ''));
  const onSearch = $derived(page.route.id === '/search');
  // The way back stands on every page of a wide window; on the areas of the side bar it has nowhere to go and keeps its place.
  const rest = $derived(!onDetail && !onSearch && [...navRows(music).map((r) => r.id.replace(/^\/library\/.*/, '/library/[kind]')), '/watchlist', '/music/library'].includes(page.route.id ?? ''));
  const back = () => void (history.length > 1 ? history.back() : goto(resolve('/')));
  const tabs = $derived([...navRows(music).slice(0, 4), { id: '/search', label: t('Suche'), href: searchHref(music), sign: 'search', lit: 'searchF' } as NavRow]);
  // Live search: a click into the field or the first letter opens the search page (remembering where you came from), the page
  // itself looks up what is typed after a short pause. An emptied field shows the last words; Esc in it goes back.
  if (onSearchAtStart()) search.text = queryParam(page.url, 'q');
  function onSearchAtStart() {
    return page.route.id === '/search' && search.text === '';
  }
  function open() {
    if (onSearch) return;
    search.origin = page.url.pathname + page.url.search + page.url.hash;
    const text = search.text.trim();
    void goto(searchHref(music, text), { reset: false });
  }
  const typing = () => void (search.text.trim() && open());
  function keys(e: KeyboardEvent) {
    if (e.key !== 'Escape' || !onSearch || search.text) return;
    e.preventDefault();
    if (search.origin) history.back();
    else void goto(resolve('/'));
  }
  function find(e: SubmitEvent) {
    e.preventDefault();
    typing();
    search.remember();
  }
  $effect(() => {
    if (session.user) void session.checkAvatar();
  });
  const initial = $derived((session.user?.name ?? '?').slice(0, 1).toUpperCase());
  // Profile picture from the engine; without one (or while it loads) the initial stays.
  let picFailed = $state('');
  let picShown = $state('');
  const pic = $derived(session.user && session.hasAvatar ? userImageUrl(session.user.id) + (session.avatarRev ? `&v=${session.avatarRev}` : '') : '');
  // The veil comes in as soon as content runs under the bar; on a title page once the big name runs under it.
  // Written straight to the element: no state, no new drawing per step of the scroll.
  let bar: HTMLElement | undefined = $state();
  function shade() {
    if (!bar) return;
    const y = Math.max(window.scrollY, 0);
    const name = onDetail ? document.querySelector<HTMLElement>('[data-name]') : null;
    const from = name ? name.getBoundingClientRect().top + y - 20 : 0;
    const v = name ? Math.max(0, Math.min(1, (y - from) / 50)) : Math.min(1, y / 30);
    bar.style.setProperty('--v', String(v));
    // The small name waits until the last line of the big one has left the bar, or the two would lie on each other.
    const small = name && bar.querySelector('.tt');
    const n = small ? Math.max(0, Math.min(1, (small.getBoundingClientRect().top - name.getBoundingClientRect().bottom) / 20)) : v;
    bar.style.setProperty('--n', String(n));
  }
  $effect(() => {
    if (!bar) return;
    void onDetail;
    shade();
    window.addEventListener('scroll', shade, { passive: true });
    return () => window.removeEventListener('scroll', shade);
  });
  // Leaving the search page by any other way (a result, a tab) empties the field.
  afterNavigate((nav) => {
    closeMenu();
    // Only the settings came or went over this page.
    if (nav.shallow) return;
    shade();
    if (nav.to?.route.id !== '/search') search.text = '';
  });

  // On a phone the areas that found no place in the bar at the bottom stand in the profile.
  // In the music half "Anfragen" stands in that bar and means music: not a second one that leads elsewhere.
  const more = $derived(navRows(false).slice(4).filter((r) => !(music && musicFlag.wish && r.id === '/requests')));
  function profile(b: HTMLElement) {
    const phone = matchMedia('(max-width: 759px)').matches;
    const rows: (MenuRow | false)[] = [
      phone && { n: 'bookmarkO', label: t('Merkliste'), href: resolve('/watchlist') },
      ...(phone ? more.map((r): MenuRow => ({ n: r.sign, label: r.label, href: r.href })) : []),
      requestsFlag.enabled && issuesAny(issueRights.access) && { n: 'report', label: t('Probleme'), href: resolve('/issues') },
      { n: 'tv', label: t('Gerät verbinden'), href: resolve('/connect') },
      { n: 'external', label: appName(music), href: appPlace(music ? 'music' : 'player', navigator.userAgent, lang === 'de').href },
      { n: 'gear', label: t('Einstellungen'), href: resolve('/settings') },
      { n: 'people', label: t('Profil wechseln'), pick: () => void session.signOut() },
      { n: 'out', label: t('Abmelden'), pick: () => void leave() }
    ];
    openMenu(b, { title: session.user?.name ?? '', sub: session.user?.isAdmin ? t('Administrator') : undefined, rows: rows.filter((r): r is MenuRow => !!r) });
  }
  async function leave() {
    const server = await v1.system().then((x) => x.name, () => '');
    if (await ask(server ? t('Von {server} abmelden?', { server }) : t('Abmelden?'), t('Abmelden'))) await session.signOut();
  }
  let field: HTMLInputElement | undefined = $state();
  function clear() {
    search.text = '';
    field?.focus({ preventScroll: true });
  }
</script>

<SideNav {music} />

<!-- The page runs under the bar into a blur and its own ground. -->
<header class="topbar" class:sub={onDetail} bind:this={bar}>
  <div class="veil" class:s-tinted={music} aria-hidden="true">{#if music}<Ground over />{:else}<i></i><i></i>{/if}</div>
  <div class="s-top s-page">
    <Round n="left" label={t('Zurück')} class={onDetail ? '' : 'wide'} disabled={rest} onclick={back} />
    <form class="find" role="search" onsubmit={find}>
      <label class="s-search s-glass">
        <Sign n="mag" />
        <input bind:this={field} type="search" name="q" bind:value={search.text} oninput={typing} onclick={open} onkeydown={keys} placeholder={music ? t('Songs, Alben und Künstler') : t('Filme, Serien und Folgen')} aria-label={t('Suchen')} enterkeyhint="search" autocomplete="off" />
        <button type="button" aria-label={t('Suche leeren')} onclick={clear}><Sign n="clear" /></button>
      </label>
    </form>
    {#if onDetail}
      <span class="tt" aria-hidden="true">{frame.title}</span>
      {#if page.route.id !== '/issues' && !music}<Round n="share" label={t('Teilen')} onclick={() => share(frame.title || document.title)} />{/if}
    {:else}<span class="left"><ProductSwitch {music} /></span>{/if}
    <div class="s-tr" class:wide={onDetail}>
      <NoticeBell />
      <Round label="{t('Profil')} {session.user?.name ?? ''}" class="s-ava" aria-haspopup="menu" aria-expanded="false" onclick={(e) => profile(e.currentTarget)}
        ><span>{initial}</span>{#if pic && picFailed !== pic}<img class="pic" class:in={picShown === pic} src={pic} alt="" decoding="async" onload={() => (picShown = pic)} onerror={() => (picFailed = pic)} />{/if}</Round
      >
    </div>
  </div>
</header>

{#if !onTitle()}
  <nav class="tabs s-page" aria-label={t('Bereiche')}>
    {#each tabs as r (r.id)}
      {@const on = isOn(r.id)}
      <a aria-current={on ? 'page' : undefined} href={r.href}><Sign n={on && r.lit ? r.lit : r.sign} />{r.label}</a>
    {/each}
  </nav>
{/if}

<style>
  .topbar {
    position: fixed;
    isolation: isolate;
    z-index: 5;
    inset: 0 0 auto var(--side-w, 0);
    height: 0;
  }

  .topbar .s-top {
    position: absolute;
    top: calc(var(--p-16) + env(safe-area-inset-top));
  }

  /* the empty places between the buttons belong to the page underneath */
  .s-top {
    pointer-events: none;
  }

  .s-top > :global(*) {
    pointer-events: auto;
  }

  .veil {
    position: absolute;
    z-index: -1;
    inset: 0 0 auto;
    height: calc(var(--p-150) + env(safe-area-inset-top));
    opacity: var(--v, 0);
    pointer-events: none;
  }

  .veil i {
    position: absolute;
    inset: 0;
    -webkit-backdrop-filter: var(--blur-veil-soft);
    backdrop-filter: var(--blur-veil-soft);
    mask-image: var(--gradient-veil-soft);
    -webkit-mask-image: var(--gradient-veil-soft);
  }

  .veil i + i {
    -webkit-backdrop-filter: var(--blur-veil-strong);
    backdrop-filter: var(--blur-veil-strong);
    mask-image: var(--gradient-veil-strong);
    -webkit-mask-image: var(--gradient-veil-strong);
  }

  /* the ground of the page itself: a title page sets --page-tone to its own tint */
  .veil:not(.s-tinted)::after {
    content: '';
    position: absolute;
    inset: 0;
    background: var(--page-tone, var(--color-surface-base));
    mask-image: var(--gradient-header-scrim);
    -webkit-mask-image: var(--gradient-header-scrim);
  }

  .find {
    flex: 1;
  }

  .find button {
    pointer-events: auto;
  }

  .left {
    display: none;
  }

  .s-top > :global(button:disabled) {
    color: var(--color-text-tertiary);
    cursor: default;
  }

  .tt {
    display: none;
    flex: 1;
    overflow: hidden;
    text-align: center;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--p-17);
    font-weight: 600;
    line-height: var(--p-21);
    opacity: var(--n, 0);
    pointer-events: none !important;
  }

  .pic {
    position: absolute !important;
    inset: 0;
    width: 100%;
    height: 100%;
    border-radius: 50%;
    object-fit: cover;
    opacity: 0;
    transition: opacity var(--time-quick);
  }

  .pic.in {
    opacity: 1;
  }

  .tabs {
    display: none;
  }

  @media (max-width: 759px) {
    .find,
    .s-top > :global(.wide) {
      display: none;
    }

    .tt {
      display: block;
    }

    .left {
      display: block;
    }

    .topbar .s-top {
      top: calc(var(--p-16) + env(safe-area-inset-top));
    }

    .tabs {
      position: fixed;
      z-index: 5;
      inset: auto 0 0;
      display: flex;
      height: calc(var(--p-83) + env(safe-area-inset-bottom) / 2);
      padding: var(--p-10) var(--p-20) 0;
    }

    /* the page runs out into the ground under the bar */
    .tabs::before {
      content: '';
      position: absolute;
      inset: auto 0 0;
      height: var(--p-207);
      background: var(--color-surface-base);
      mask-image: var(--gradient-header-scrim);
      -webkit-mask-image: var(--gradient-header-scrim);
      transform: scaleY(-1);
      pointer-events: none;
    }

    .tabs a {
      position: relative;
      flex: 1;
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: var(--p-3);
      height: var(--p-44);
      font-size: var(--p-10);
      font-weight: 500;
      line-height: var(--p-12);
      letter-spacing: 0.08px;
      color: var(--color-text-tertiary);
      -webkit-touch-callout: none;

      --s: var(--p-24);
    }

    .tabs a[aria-current] {
      color: var(--color-accent-base);
    }

    .tabs a:active,
    .tabs a[data-going] {
      opacity: 0.6;
    }
  }
</style>
