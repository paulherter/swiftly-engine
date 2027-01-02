<script lang="ts">
  import '../app.css';
  import { tick, untrack } from 'svelte';
  import { navigating, page } from '$app/state';
  import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import type { Snippet } from 'svelte';
  import Topbar from '#lib/ui/Topbar.svelte';
  import { session } from '#lib/state/session.svelte';
  import MiniPlayer from '#lib/ui/MiniPlayer.svelte';
  import { remote } from '#lib/state/remote.svelte';
  import MusicBar from '#lib/ui/music/MusicBar.svelte';
  import { music } from '#lib/state/music-player.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { inMusic, musicPlace, onTitle } from '#lib/nav.svelte';
  import Ground from '#lib/ui/Ground.svelte';
  import { writes } from '#lib/api/core';
  import { calm, motion } from '#lib/parts/motion';
  import { drawsSoft } from '#lib/parts/soft';
  import { glideSide, sideEdge } from '#lib/parts/side-glide';
  import { here, inSettings, loadPage } from '#lib/settings/here.svelte';
  import Over from '#lib/settings/Over.svelte';
  import { appStands } from '#lib/state/visit.svelte';
  import { opening } from '#lib/title/detail';

  let { children }: { children: Snippet } = $props();
  const onLogin = $derived(page.route.id === '/login' || page.route.id === '/setup' || page.route.id === '/claim');
  const onAdmin = $derived(/^\/(admin|settings)/.test(page.route.id ?? ''));
  const bare = $derived(onLogin || (page.route.id as string) === '/connect' || page.route.id === '/play/[id]' || onAdmin);
  const half = $derived(!bare && inMusic());
  // The side bar of music is wider (parts.css). It glides only from one half to the other, not when the frame comes or goes.
  let glides: ReturnType<typeof setTimeout> | undefined;
  /** How wide it stood on the screen when it set off: the page glides from there. */
  let beside: number | undefined;
  $effect.pre(() => {
    if (bare) return;
    const root = document.documentElement;
    const now = half ? 'music' : 'player';
    if (root.dataset.half === now) return;
    const side = document.querySelector('aside.side');
    if (root.dataset.half && side) {
      beside = sideEdge(side);
      root.dataset.glide = '';
      clearTimeout(glides);
      glides = setTimeout(() => delete root.dataset.glide, 600);
    }
    root.dataset.half = now;
  });
  if (drawsSoft(navigator.userAgent)) document.documentElement.dataset.soft = '';
  const allowed = $derived(onLogin || session.signedIn);

  if (session.signedIn) void session.checkRole();

  // The stored queue comes back (paused) once we know this person has music.
  $effect(() => {
    if (!bare && session.signedIn && musicFlag.pages) untrack(() => void music.restore());
  });
  // What the other devices of this person play. The player listens too: it offers them.
  const listens = $derived(!onLogin && !onAdmin && session.signedIn);
  $effect(() => (listens ? untrack(() => remote.listen()) : undefined));
  // Music belongs to the Music half: going over to Player stops it and takes its bar away.
  const place = $derived(musicPlace());
  $effect(() => {
    void page.url.pathname;
    if (place === 'music') untrack(() => music.enterMusic());
    else if (place === 'player') untrack(() => music.leaveMusic());
  });
  // Leaving the page (close, reload, tab hidden) keeps the place within a second.
  $effect(() => {
    const hide = () => music.flushNow();
    const vis = () => document.visibilityState === 'hidden' && music.flushNow();
    addEventListener('pagehide', hide);
    document.addEventListener('visibilitychange', vis);
    return () => {
      removeEventListener('pagehide', hide);
      document.removeEventListener('visibilitychange', vis);
    };
  });
  // The settings lie over the page they were opened from (settings/here.svelte.ts): the router keeps that page, and only the address
  // goes to them. A page with nothing to come back to (sign-in, player, set-up) makes way for them.
  const real = $derived(inSettings(page.route.id) && !page.error);
  const wanted = $derived(inSettings(page.shallow?.route?.id) ? page.shallow : real && !page.shallow ? page : null);
  const behind = $derived(!onLogin && !onAdmin && !page.error && page.route.id !== '/play/[id]');
  const covered = $derived(here.at !== null && !here.leaving);
  $effect(appStands);
  let title = '';
  let from = '';
  let height = 0;
  $effect.pre(() => {
    const w = wanted;
    const url = page.url.href;
    untrack(() => {
      if (!w?.route?.id) {
        // Also what is still loading is called off, or it would lie over the page one has gone to.
        if (!here.at || here.leaving) return here.hide();
        if (soon) renew();
        // The page behind never went, so it does not say its name again.
        if (title && from === url) document.title = title;
        here.hide();
        // Where a scroll bar takes room the page was a little wider meanwhile.
        if (from === url) void tick().then(() => Math.abs(scrollY - height) > 1 && scrollTo({ top: height, behavior: 'instant' }));
        return;
      }
      if (!here.at) {
        [title, from, height] = [real ? '' : document.title, url, scrollY];
        // A scroll bar that takes room keeps it while the page can not be scrolled, or the page would be wider beside the window.
        document.documentElement.style.setProperty('--bar-room', here.wide && innerWidth > document.documentElement.clientWidth ? 'stable' : 'auto');
      }
      here.show({ id: w.route.id, params: w.params ?? {}, url: w.url, key: page.state.same ?? w.url.hash.split('?')[0] });
    });
  });
  // Loaded anew over the settings and then back: the router takes the page behind for the one it has and changes the address alone,
  // and would not load it when asked. It starts from the address, as for one typed in by hand.
  $effect(() => {
    if (real && !page.shallow && !inSettings(page.url.hash.slice(1).split('?')[0])) location.reload();
  });
  beforeNavigate((n) => void (n.to?.route.id === '/item/[id]' && n.to.params?.id && n.to.params.id !== page.params.id && !n.shallow && opening(n.to.params.id)));
  // The link that was pressed stays down until its page is there: some wait for the answer of the server before they open. Another one
  // pressed meanwhile takes its place.
  let pressed: HTMLElement | null | undefined;
  $effect(() => {
    if (!navigating.to || navigating.type !== 'link' || !pressed) return;
    const link = pressed;
    link.dataset.going = '';
    return () => void delete link.dataset.going;
  });
  // From the upper edge of the window: far down in a list the whole way of the page would else be a jump of a hundred pixels.
  afterNavigate(() => stand?.style.setProperty('--settle-y', `${scrollY}px`));
  let going = 0;
  beforeNavigate((n) => {
    const mine = ++going;
    const id = n.to?.route?.id;
    if (!id || !inSettings(id) || !behind || n.shallow || n.type === 'popstate') return;
    n.cancel();
    const to = n.to!.url;
    void loadPage(id).catch(() => {}).then(() => { if (mine === going) return goto(to, { shallow: true, replace: to.href === page.shallow?.url.href }); });
  });
  // Something was changed in the settings: the page behind is built once more, at the same place. It can be seen beside the window, so a
  // picture of the old one stands there until the new one is whole.
  let turn = $state(0);
  let soon: ReturnType<typeof setTimeout> | undefined;
  let stand: HTMLElement | undefined = $state();
  let old: HTMLElement | undefined;
  writes.heard = () => {
    if (!here.at || here.leaving || real) return;
    clearTimeout(soon);
    soon = setTimeout(renew, 300);
  };
  function whole() {
    stand?.classList.remove('coming');
    old?.remove();
    old = undefined;
  }
  function renew() {
    clearTimeout(soon);
    soon = undefined;
    if (!stand) return void turn++;
    if (!old) {
      old = stand.cloneNode(true) as HTMLElement;
      stand.before(old);
      stand.classList.add('coming');
    }
    const y = height;
    const mine = ++turn;
    const end = performance.now() + 4000;
    let calmly = 0;
    const look = () => {
      if (mine !== turn || !stand) return;
      const page = stand;
      const busy =
        page.querySelector('[aria-busy=true], .sk, .s-sk, .msk') ||
        page.getAnimations({ subtree: true }).some((a) => a.effect?.getComputedTiming().iterations !== Infinity && a.playState === 'running') ||
        [...page.querySelectorAll('img')].some((i) => !i.complete && i.getBoundingClientRect().top < innerHeight && i.getBoundingClientRect().bottom > 0);
      calmly = busy ? 0 : calmly + 1;
      if (calmly < 6 && performance.now() < end) return void requestAnimationFrame(look);
      whole();
      if (here.at && Math.abs(scrollY - y) > 1) scrollTo({ top: y, behavior: 'instant' });
    };
    void tick().then(look);
  }

  // A page that arrives is there at once and only settles a little, as an area of the app (SectionContent in Shared/Style.swift):
  // the same on every change of page, whatever the page is made of. The bars and the light behind stay.
  const where = $derived(page.url.hash.split('?')[0]);
  let was = '';
  let settling: Animation | undefined;
  $effect(() => {
    const now = where;
    untrack(() => {
      const go = was && was !== now && !inSettings(was.slice(1)) && !bare && stand;
      was = now;
      whole();
      const old = beside;
      beside = undefined;
      if (!go || calm()) return;
      settling?.cancel();
      const way = old === undefined ? 0 : old - go.getBoundingClientRect().left;
      const small = `scale(${getComputedStyle(go).getPropertyValue('--scale-enter')})`;
      settling = go.animate([{ transform: Math.abs(way) < 1 ? small : `translateX(${way}px) ${small}` }, { transform: 'none' }], motion('page'));
      const side = old === undefined ? null : document.querySelector('aside.side');
      if (side) glideSide(side, old!);
    });
  });
  // The search goes from half to half on its own page: nothing settles there, and the next page has nothing to do with it.
  $effect(() => {
    void half;
    beside = undefined;
  });
  $effect(() => {
    if (!onLogin && !session.signedIn) void goto(resolve('/login'), { replace: true });
  });
</script>

<svelte:document onclickcapture={(e) => (pressed = (e.target as Element | null)?.closest?.('a'))} />

{#if allowed}
  <div class="page" class:framed={!bare} class:music={!bare && music.shown} class:music-half={half} class:no-tabs={onTitle()} class:has-column={half && music.shown} inert={covered} aria-hidden={covered || undefined}>
    <Ground />
    {#if !bare}<Topbar />{/if}
    <div class="stand" bind:this={stand}>{#key turn}{#if !real}{@render children()}{/if}{/key}</div>
    {#if !bare && music.shown}<MusicBar column={half} />{:else if !bare}<MiniPlayer />{/if}
  </div>
  {#if here.at}<Over />{/if}
{/if}
