<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from '#lib/ui/Icon.svelte';
  import Sheet from '#lib/ui/Sheet.svelte';
  import { resolve } from '$app/paths';
  import { imageUrl, v1, engineUrl } from '#lib/api/client';
  import { photosApi } from '#lib/api/photos';
  import { probeCaps } from '#lib/player/caps';
  import type { Item, PhotoInfo } from '#lib/api/types';
  import { DISSOLVE_MS, SLIDE_MS, nextPhoto } from '#lib/slideshow-rules';
  import { camera, clampPan, lensLine, place, takenOf, zoomAround } from '#lib/photos-rules';
  import { errorText } from '#lib/api/error-text';
  import { t, lang } from '#lib/i18n';

  // The full-screen viewer: the picture follows the finger (swipe sideways = next, down = close), pinch / wheel / double tap zoom, arrow keys.
  // Only transform and opacity move. Videos play inline.
  let { items, start, onclose }: { items: Item[]; start: number; onclose: () => void } = $props();
  // svelte-ignore state_referenced_locally
  let index = $state(start);
  let W = $state(0);
  let H = $state(0);
  let x = $state(0);
  let y = $state(0);
  let scale = $state(1);
  let tx = $state(0);
  let ty = $state(0);
  let anim = $state(false); // a settling move: with transition; a drag: without
  let zoomAnim = $state(false);
  let leaving = $state(false);
  let chrome = $state(true);
  let infoOpen = $state(false);
  // Slideshow: every picture stays SLIDE_MS, then dissolves into the next one (opacity only; reduced motion cuts). Clips are skipped.
  let show = $state<'off' | 'play' | 'pause'>('off');
  let incoming = $state(-1);
  let stage: HTMLElement | undefined = $state();
  let opener: Element | null = null;
  const measure = () => {
    W = stage?.clientWidth ?? W;
    H = stage?.clientHeight ?? H;
  };
  const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const locale = lang === 'de' ? 'de-DE' : 'en-GB';
  const item = $derived(items[index]);
  const fade = $derived(Math.max(0.25, 1 - Math.abs(y) / Math.max(1, H * 0.7)));
  const wide = $derived(Math.max(W, H) * (typeof devicePixelRatio === 'number' ? devicePixelRatio : 1));
  const px = $derived(wide > 1700 ? 2560 : wide > 1000 ? 1600 : wide > 600 ? 1024 : 640);
  const slides = $derived([-1, 0, 1].map((k) => ({ k, i: items[index + k] })).filter((s) => s.i));
  let broken = $state<Record<string, true>>({});
  let loaded = $state<Record<string, true>>({});

  onMount(() => {
    opener = document.activeElement;
    stage?.focus();
    measure();
    return () => (opener instanceof HTMLElement ? opener.focus({ preventScroll: true }) : undefined);
  });

  const canShow = $derived(nextPhoto(items, -1) >= 0);
  function startShow() {
    if (!canShow) return;
    reset();
    if (item.kind === 'video') index = nextPhoto(items, index) >= 0 ? nextPhoto(items, index) : nextPhoto(items, -1);
    show = 'play';
    chrome = false;
  }
  function stopShow() {
    show = 'off';
    incoming = -1;
    chrome = true;
  }
  function toggleShow() {
    if (show === 'off') startShow();
    else if (show === 'play') {
      show = 'pause';
      chrome = true;
    } else {
      show = 'play';
      chrome = false;
    }
  }
  async function advance(from: number) {
    const n = nextPhoto(items, from);
    if (n < 0) return stopShow();
    if (calm()) {
      reset();
      index = n;
      return;
    }
    // Wait (at most 3 s) until the next picture is decoded, so the dissolve never shows a blank.
    const im = new Image();
    im.src = imageUrl(items[n].id, 'primary', px);
    await Promise.race([im.decode().catch(() => {}), new Promise((r) => setTimeout(r, 3000))]);
    if (show !== 'play' || index !== from) return;
    incoming = n;
  }
  $effect(() => {
    if (show !== 'play' || incoming >= 0 || infoOpen || leaving) return;
    const from = index;
    const timer = setTimeout(() => void advance(from), SLIDE_MS);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    if (incoming < 0) return;
    const n = incoming;
    const timer = setTimeout(() => {
      reset();
      index = n;
      incoming = -1;
    }, DISSOLVE_MS);
    return () => clearTimeout(timer);
  });

  function close() {
    if (leaving) return;
    leaving = true;
    if (calm()) return onclose();
    setTimeout(onclose, 140);
  }
  function reset(smooth = false) {
    zoomAnim = smooth;
    scale = 1;
    tx = 0;
    ty = 0;
    if (smooth) setTimeout(() => (zoomAnim = false), 220);
  }
  let busy = false;
  function go(dir: 1 | -1) {
    measure();
    const n = index + dir;
    if (busy || n < 0 || n >= items.length) return back();
    incoming = -1; // a hand swipe wins over a running dissolve
    busy = true;
    reset();
    anim = !calm();
    x = -dir * W;
    setTimeout(() => {
      anim = false;
      index = n;
      x = 0;
      busy = false;
    }, calm() ? 0 : 260);
  }
  function back() {
    anim = !calm();
    x = 0;
    y = 0;
    setTimeout(() => (anim = false), 260);
  }
  function setScale(next: number, cx: number, cy: number) {
    const s = Math.min(6, Math.max(1, next));
    const z = zoomAround(tx, ty, scale, s, cx, cy);
    const p = clampPan(z.tx, z.ty, s, W, H);
    if (s > 1.01 && show === 'play') toggleShow();
    scale = s;
    tx = p.tx;
    ty = p.ty;
  }

  // Pointers: one finger drags (or pans a zoomed picture), two pinch.
  const ptr = new Map<number, { x: number; y: number }>();
  let g = { sx: 0, sy: 0, t: 0, mode: '' as '' | 'h' | 'v' | 'pan', bx: 0, by: 0, vx: 0, vy: 0, lx: 0, ly: 0, lt: 0, d0: 0, s0: 1, moved: false };
  let lastTap = { t: 0, x: 0, y: 0 };
  const dist = () => {
    const [a, b] = [...ptr.values()];
    return Math.hypot(a.x - b.x, a.y - b.y);
  };
  function down(e: PointerEvent) {
    measure();
    if ((e.target as HTMLElement).closest('button, a, video')) return;
    stage?.setPointerCapture(e.pointerId);
    ptr.set(e.pointerId, { x: e.clientX, y: e.clientY });
    anim = false;
    if (ptr.size === 2) return void (g = { ...g, d0: dist(), s0: scale, mode: 'pan', moved: true });
    g = { sx: e.clientX, sy: e.clientY, t: e.timeStamp, mode: scale > 1.01 ? 'pan' : '', bx: tx, by: ty, vx: 0, vy: 0, lx: e.clientX, ly: e.clientY, lt: e.timeStamp, d0: 0, s0: scale, moved: false };
  }
  function move(e: PointerEvent) {
    if (!ptr.has(e.pointerId)) return;
    ptr.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const r = stage!.getBoundingClientRect();
    if (ptr.size === 2) {
      const [a, b] = [...ptr.values()];
      setScale((g.s0 * dist()) / g.d0, (a.x + b.x) / 2 - r.left - W / 2, (a.y + b.y) / 2 - r.top - H / 2);
      return;
    }
    const dx = e.clientX - g.sx;
    const dy = e.clientY - g.sy;
    const dt = Math.max(1, e.timeStamp - g.lt);
    g.vx = (e.clientX - g.lx) / dt;
    g.vy = (e.clientY - g.ly) / dt;
    g.lx = e.clientX;
    g.ly = e.clientY;
    g.lt = e.timeStamp;
    if (g.mode === '' && Math.max(Math.abs(dx), Math.abs(dy)) > 8) g.mode = Math.abs(dx) > Math.abs(dy) ? 'h' : 'v';
    if (Math.max(Math.abs(dx), Math.abs(dy)) > 8) g.moved = true;
    if (g.mode === 'pan') {
      const p = clampPan(g.bx + dx, g.by + dy, scale, W, H);
      tx = p.tx;
      ty = p.ty;
    } else if (g.mode === 'h') {
      const edge = (dx > 0 && index === 0) || (dx < 0 && index === items.length - 1);
      x = edge ? dx * 0.35 : dx;
    } else if (g.mode === 'v') y = dy;
  }
  function up(e: PointerEvent) {
    if (!ptr.delete(e.pointerId)) return;
    if (ptr.size === 1) return void ((g = { ...g, mode: 'pan', sx: [...ptr.values()][0].x, sy: [...ptr.values()][0].y, bx: tx, by: ty })); // one finger of a pinch stays down: pan on
    if (scale < 1.05 && g.mode === 'pan' && g.moved) reset(true);
    if (g.mode === 'h') {
      if (Math.abs(x) > W * 0.25 || Math.abs(g.vx) > 0.5) go(x < 0 || g.vx < -0.5 ? 1 : -1);
      else back();
    } else if (g.mode === 'v') {
      if (Math.abs(y) > 120 || Math.abs(g.vy) > 0.6) {
        anim = !calm();
        y = Math.sign(y || g.vy) * H;
        setTimeout(onclose, calm() ? 0 : 200);
      } else back();
    } else if (!g.moved) {
      const double = e.timeStamp - lastTap.t < 320 && Math.hypot(e.clientX - lastTap.x, e.clientY - lastTap.y) < 30;
      if (double) {
        lastTap.t = 0;
        toggleZoom(e.clientX, e.clientY);
      } else {
        lastTap = { t: e.timeStamp, x: e.clientX, y: e.clientY };
        setTimeout(() => lastTap.t === e.timeStamp && (show === 'off' ? (chrome = !chrome) : toggleShow()), 320);
      }
    }
    g.mode = '';
  }
  function toggleZoom(cx: number, cy: number) {
    const r = stage!.getBoundingClientRect();
    zoomAnim = !calm();
    if (scale > 1.01) reset(true);
    else setScale(2.5, cx - r.left - W / 2, cy - r.top - H / 2);
    setTimeout(() => (zoomAnim = false), 220);
  }
  // The viewer lives under <body>: a transformed page ancestor would turn `fixed` into `relative`, and the top bar must lie under it.
  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }
  function wheel(node: HTMLElement) {
    const on = (e: WheelEvent) => {
      if (infoOpen) return;
      e.preventDefault();
      if (items[index]?.kind === 'video') return;
      const r = node.getBoundingClientRect();
      const k = e.ctrlKey ? 0.01 : 0.0018;
      setScale(scale * Math.exp(-e.deltaY * k), e.clientX - r.left - W / 2, e.clientY - r.top - H / 2);
    };
    node.addEventListener('wheel', on, { passive: false });
    return { destroy: () => node.removeEventListener('wheel', on) };
  }
  function key(e: KeyboardEvent) {
    if (infoOpen || e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'ArrowRight') go(1);
    else if (e.key === 'ArrowLeft') go(-1);
    else if (e.key === ' ') {
      if ((e.target as HTMLElement | null)?.closest('button, a, video')) return;
      toggleShow();
    } else if (e.key === 'Escape') show !== 'off' ? stopShow() : scale > 1.01 ? reset(true) : close();
    else if (e.key === '+' || e.key === '=') setScale(scale * 1.4, 0, 0);
    else if (e.key === '-') setScale(scale / 1.4, 0, 0);
    else if (e.key === '0') reset(true);
    else if (e.key === 'i') infoOpen = true;
    else return;
    e.preventDefault();
  }

  // The info sheet: one call per photo, remembered while the viewer is open.
  type Info = { kind: 'loading' } | { kind: 'error'; message: string } | { kind: 'ready'; data: PhotoInfo };
  let info = $state<Info>({ kind: 'loading' });
  const seen = new Map<string, PhotoInfo>();
  async function loadInfo() {
    const id = item.id;
    const hit = seen.get(id);
    if (hit) return void (info = { kind: 'ready', data: hit });
    info = { kind: 'loading' };
    try {
      const d = await photosApi.info(id);
      seen.set(id, d);
      if (item.id === id) info = { kind: 'ready', data: d };
    } catch (e) {
      if (item.id === id) info = { kind: 'error', message: errorText(e) };
    }
  }
  $effect(() => {
    if (infoOpen) void loadInfo();
  });
  const when = (ms: number) => new Intl.DateTimeFormat(locale, { dateStyle: 'full', timeStyle: 'short', timeZone: 'UTC' }).format(ms);
  const num = (n: number) => new Intl.NumberFormat(locale, { maximumFractionDigits: 4 }).format(n);
  const dims = $derived(item.image?.width && item.image?.height ? `${item.image.width} × ${item.image.height}` : '');

  // A video plays through the normal plan; one the browser cannot play directly goes to the player page.
  let clip = $state<{ id: string; src?: string; failed?: true }>({ id: '' });
  $effect(() => {
    const it = item;
    if (it.kind !== 'video' || clip.id === it.id) return;
    clip = { id: it.id };
    void (async () => {
      try {
        const p = await v1.plan({ itemId: it.id, capabilities: await probeCaps() });
        if (clip.id !== it.id) return;
        clip = p.hls || p.method === 'transcode' || p.method === 'needs_player' ? { id: it.id, failed: true } : { id: it.id, src: engineUrl(p.url) };
      } catch {
        if (clip.id === it.id) clip = { id: it.id, failed: true };
      }
    })();
  });
</script>

<svelte:window onkeydown={key} />

<div class="pv" class:leaving role="dialog" aria-modal="true" aria-label={t('Foto {n} von {total}', { n: index + 1, total: items.length })} tabindex="-1" bind:this={stage} bind:clientWidth={W} bind:clientHeight={H} use:portal use:wheel onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up}>
  <div class="back" style:opacity={fade}></div>
  <div class="pvstrip" class:anim style:transform="translate3d({x}px, {y}px, 0)">
    {#each slides as s (s.i.id)}
      <div class="slide" style:transform="translate3d({s.k * 100}%, 0, 0)">
        {#if s.i.kind === 'video'}
          {#if s.k === 0 && clip.src}
            <!-- svelte-ignore a11y_media_has_caption -->
            <video src={clip.src} controls playsinline autoplay poster={imageUrl(s.i.id, 'primary', 1024)}></video>
          {:else if s.k === 0 && clip.failed}
            <div class="msg"><Icon lucide="image-off" role="hero" /><p>{t('Das Video spielt hier nicht. Der Player kann es.')}</p><a class="prim" href={resolve('/play/[id]', { id: s.i.id })}>{t('Im Player öffnen')}</a></div>
          {:else}
            <img class="still" class:loaded={true} alt="" src={imageUrl(s.i.id, 'primary', 1024)} />
            {#if s.k === 0}<span class="spin" aria-hidden="true"></span>{/if}
          {/if}
        {:else if broken[s.i.id]}
          <div class="msg"><Icon lucide="image-off" role="hero" /><p>{t('Das Foto lässt sich nicht laden.')}</p></div>
        {:else}
          <img
            class="ph"
            class:loaded={loaded[s.i.id]}
            class:zoomanim={zoomAnim && s.k === 0}
            style:background-color={loaded[s.i.id] ? undefined : s.i.image?.color}
            style:transform={s.k === 0 ? `translate3d(${tx}px, ${ty}px, 0) scale(${scale})` : undefined}
            src={imageUrl(s.i.id, 'primary', px)}
            alt={s.i.title}
            draggable="false"
            decoding="async"
            onload={() => (loaded[s.i.id] = true)}
            onerror={() => (broken[s.i.id] = true)}
          />
        {/if}
      </div>
    {/each}
  </div>
  {#if incoming >= 0 && items[incoming]}<img class="ph xfade" alt="" src={imageUrl(items[incoming].id, 'primary', px)} draggable="false" />{/if}
  <div class="chrome" class:hide={!chrome || scale > 1.01}>
    <span class="count" aria-hidden="true">{index + 1} / {items.length}</span>
    <span class="grow"></span>
    {#if canShow}
      <button class="rb" aria-label={show === 'play' ? t('Diashow pausieren') : show === 'pause' ? t('Diashow fortsetzen') : t('Diashow starten')} title={show === 'play' ? t('Diashow pausieren') : show === 'pause' ? t('Diashow fortsetzen') : t('Diashow starten')} onclick={toggleShow}>
        <Icon lucide={show === 'play' ? 'pause' : 'play'} role="control" />
      </button>
    {/if}
    <button class="rb" aria-label={t('Infos')} title={t('Infos')} onclick={() => (infoOpen = true)}><Icon lucide="info" role="control" /></button>
    <button class="rb" aria-label={t('Schließen')} title={t('Schließen')} onclick={close}><Icon lucide="x" role="control" /></button>
  </div>
  {#if index > 0}<button class="arrow l" aria-label={t('Zurück')} onclick={() => go(-1)}><Icon lucide="chevron-left" role="control" /></button>{/if}
  {#if index < items.length - 1}<button class="arrow r" aria-label={t('Weiter')} onclick={() => go(1)}><Icon lucide="chevron-right" role="control" /></button>{/if}
  <div class="cap" class:hide={!chrome || scale > 1.01}><b>{item.title}</b><span>{when(takenOf(item))}</span></div>
</div>

{#if infoOpen}
  <Sheet title={item.title} close={() => (infoOpen = false)}>
    <dl class="info">
      <dt>{item.premiereAt ? t('Aufgenommen') : t('Dateidatum')}</dt><dd>{when(takenOf(item))}</dd>
      {#if info.kind === 'ready'}
        {@const d = info.data}
        {#if camera(d)}<dt>{t('Kamera')}</dt><dd>{camera(d)}</dd>{/if}
        {#if lensLine(d)}<dt>{t('Belichtung')}</dt><dd>{lensLine(d)}</dd>{/if}
        {#if d.latitude !== undefined && d.longitude !== undefined}<dt>{t('Ort')}</dt><dd><Icon lucide="map-pin" role="inline" /> {place(d.latitude, d.longitude, num)}</dd>{/if}
        {#if !camera(d) && !lensLine(d) && d.latitude === undefined}<dt class="none"></dt><dd class="none">{t('Keine Aufnahmedaten in der Datei.')}</dd>{/if}
      {/if}
      {#if dims}<dt>{t('Größe')}</dt><dd>{dims}</dd>{/if}
      <dt>{t('Datei')}</dt><dd>{item.files[0]?.name ?? item.title}</dd>
    </dl>
    {#if info.kind === 'loading'}<p class="sk line" aria-busy="true"></p>{/if}
    {#if info.kind === 'error'}<p class="err" role="alert">{info.message} <button class="link" onclick={loadInfo}>{t('Nochmal versuchen')}</button></p>{/if}
  </Sheet>
{/if}

<style>
  .pv {
    position: fixed;
    inset: 0;
    z-index: 1000;
    overflow: hidden;
    touch-action: none;
    overscroll-behavior: contain;
    user-select: none;
    outline: none;
    animation: pvin 160ms cubic-bezier(0.23, 1, 0.32, 1);
  }

  .pv.leaving {
    opacity: 0;
    transition: opacity 140ms ease-out;
  }

  .back {
    position: absolute;
    inset: 0;
    background: var(--color-surface-base);
  }

  .pvstrip {
    position: absolute;
    inset: 0;
    will-change: transform;
  }

  .pvstrip.anim {
    transition: transform 260ms cubic-bezier(0.23, 1, 0.32, 1);
  }

  .slide {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .ph,
  .still {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    opacity: 0;
    transition: opacity 180ms ease-out;
    will-change: transform;
  }

  .ph.loaded,
  .still.loaded {
    opacity: 1;
  }

  .ph.xfade {
    opacity: 1;
    pointer-events: none;
    animation: pvfade 700ms ease-in-out both;
  }

  .ph.zoomanim {
    transition:
      transform 220ms cubic-bezier(0.23, 1, 0.32, 1),
      opacity 180ms ease-out;
  }

  video {
    max-width: 100%;
    max-height: 100%;
    background: var(--color-surface-base);
  }

  .spin {
    position: absolute;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 2px solid var(--color-text-tertiary);
    border-top-color: var(--color-text-primary);
    animation: pvspin 800ms linear infinite;
  }

  .msg {
    display: grid;
    gap: var(--space-3);
    justify-items: center;
    text-align: center;
    padding: var(--space-6);
    color: var(--color-text-secondary);
  }

  .chrome {
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    padding: calc(env(safe-area-inset-top) + var(--space-3)) calc(env(safe-area-inset-right) + var(--space-4)) var(--space-3) calc(env(safe-area-inset-left) + var(--space-4));
    background: linear-gradient(to bottom, color-mix(in srgb, var(--color-surface-base) 70%, transparent), transparent);
    transition: opacity 160ms ease-out;
  }

  .chrome.hide,
  .cap.hide {
    opacity: 0;
    pointer-events: none;
  }

  .grow {
    flex: 1;
  }

  .count {
    font-variant-numeric: tabular-nums;
    min-width: 7ch;
    color: var(--color-text-primary);
    font-size: 14px;
    font-weight: 500;
  }

  .rb,
  .arrow {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    border: 0;
    color: var(--color-text-primary);
    background: color-mix(in srgb, var(--color-surface-base) 60%, transparent);
    cursor: pointer;
    transition: transform 120ms ease-out;
  }

  .rb:active,
  .arrow:active {
    transform: scale(0.94);
  }

  .arrow {
    position: absolute;
    top: 50%;
    margin-top: -22px;
  }

  .arrow.l {
    left: var(--space-4);
  }

  .arrow.r {
    right: var(--space-4);
  }

  @media (hover: none) {
    .arrow {
      display: none;
    }
  }

  .cap {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    display: grid;
    gap: var(--space-hair);
    padding: var(--space-6) calc(env(safe-area-inset-right) + var(--space-4)) calc(env(safe-area-inset-bottom) + var(--space-4)) calc(env(safe-area-inset-left) + var(--space-4));
    background: linear-gradient(to top, color-mix(in srgb, var(--color-surface-base) 70%, transparent), transparent);
    transition: opacity 160ms ease-out;
    pointer-events: none;
  }

  .cap b {
    font-size: 15px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .cap span {
    font-size: 13px;
    color: var(--color-text-secondary);
  }

  .info {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: var(--space-3) var(--space-5);
    margin: 0;
  }

  .info dt {
    color: var(--color-text-tertiary);
    font-size: 13px;
  }

  .info dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .info .none {
    grid-column: 1 / -1;
    color: var(--color-text-tertiary);
  }

  .line {
    height: 14px;
    width: 60%;
  }

  .err {
    color: var(--color-text-secondary);
  }

  .link {
    all: unset;
    cursor: pointer;
    text-decoration: underline;
  }

  @keyframes pvin {
    from {
      opacity: 0;
      transform: scale(0.98);
    }
  }

  @keyframes pvfade {
    from {
      opacity: 0;
    }
  }

  @keyframes pvspin {
    to {
      transform: rotate(360deg);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .pv {
      animation: none;
    }

    .spin {
      animation: none;
    }
  }
</style>
