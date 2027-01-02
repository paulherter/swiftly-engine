<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { ApiError, engineUrl, v1 } from '#lib/api/client';
  import type { LiveChannel, LiveGroupList, LiveGuideRow, LiveInfo, LiveProgram } from '#lib/api/livetv';
  import { lang, t } from '#lib/i18n';
  import { tonesOf } from '#lib/image-tone';
  import { BEFORE, cellBox, clockTime, daysAhead, daysAway, dayStart, dayWindow, halfHours, onAir, progress } from '#lib/livetv-guide';
  import Chip from '#lib/parts/Chip.svelte';
  import { hold } from '#lib/parts/hold';
  import { openMenu } from '#lib/parts/menu';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import { liveFlag } from '#lib/state/livetv.svelte';
  import { loading, settle, type Load } from '#lib/state/load';
  import ChannelLogo from '#lib/ui/ChannelLogo.svelte';
  import Glow from '#lib/ui/Glow.svelte';
  import StateView from '#lib/ui/StateView.svelte';

  // Live TV: in a wide window the guide, on a phone the channels with what runs. A press on what runs switches it on.
  type Data = { info: LiveInfo; groups: LiveGroupList; rows: LiveGuideRow[]; next?: string };
  const PAGE = 100;
  const wide = new MediaQuery('min-width: 760px', true);

  let view = $state.raw<Load<Data>>(loading);
  let now = $state(Date.now());
  /** '' all, '*' the favourites, else the name of a group */
  let group = $state('');
  /** midnight of the day on show, 0 is today */
  let day = $state(0);
  let sheet = $state<{ p: LiveProgram; channel: LiveChannel } | null>(null);

  const span = $derived(dayWindow(day, now));
  const minutes = $derived((span.to - span.from) / 60_000);

  async function page(cursor?: string): Promise<{ rows: LiveGuideRow[]; next?: string }> {
    const q = { ...(group === '*' ? { favorite: true } : group ? { group } : {}), limit: PAGE, cursor };
    if (!wide.current) {
      const p = await v1.liveChannels(q);
      return { rows: p.items.map((channel) => ({ channel, programs: [channel.now, channel.next].filter((x) => x !== undefined) })), next: p.nextCursor };
    }
    // An hour more than is on show: the guide moves with the clock.
    const w = dayWindow(day, Date.now());
    const p = await v1.liveGuide({ ...q, from: w.from, to: w.to + (day ? 0 : 3_600_000) });
    return { rows: p.rows, next: p.nextCursor };
  }
  let run = 0;
  /** the load that brought what is on show */
  let shown = $state(0);
  let loadedAt = 0;
  /** Loads the channels from the top, as many as were there. `quiet` keeps what is on show until the new ones are here. */
  async function load(quiet = false) {
    const mine = ++run;
    const had = quiet && view.kind === 'ready' ? view.data.rows.length : 0;
    if (!quiet) view = loading;
    const r = await settle(
      async (): Promise<Data> => {
        const [info, groups] = await Promise.all([v1.liveInfo(), v1.liveGroups()]);
        liveFlag.set(info.enabled);
        if (!info.enabled) return { info, groups, rows: [] };
        let p = await page();
        const rows = p.rows;
        while (p.next && rows.length < had) {
          p = await page(p.next);
          rows.push(...p.rows);
        }
        return { info, groups, rows, next: p.next };
      },
      (d) => !d.info.enabled || (d.rows.length === 0 && !group)
    );
    if (mine !== run) return;
    shown = mine;
    stuck = false;
    loadedAt = Date.now();
    now = loadedAt;
    // What is on show stays when only the fresh copy failed.
    if (!quiet || r.kind === 'ready' || r.kind === 'empty') view = r;
  }
  /** the load whose next channels are on their way */
  let adding = 0;
  /** the next channels did not come */
  let stuck = $state(false);
  async function more() {
    if (run !== shown || adding === run || view.kind !== 'ready' || !view.data.next) return;
    const mine = (adding = run);
    stuck = false;
    const p = await page(view.data.next).catch(() => null);
    if (adding === mine) adding = 0;
    if (mine !== run || view.kind !== 'ready') return;
    if (p) view = { kind: 'ready', data: { ...view.data, rows: [...view.data.rows, ...p.rows], next: p.next } };
    else stuck = true;
  }
  let tail = $state<HTMLElement>();
  const count = $derived(view.kind === 'ready' ? view.data.rows.length : 0);
  $effect(() => {
    // A watcher speaks only when the end comes near or goes away, and a busy browser misses both at once. So every page gets a new one, which says at the start where the end is.
    void [shown, count];
    if (!tail) return;
    const io = new IntersectionObserver((l) => l.some((x) => x.isIntersecting) && void more(), { rootMargin: '200% 0px' });
    io.observe(tail);
    return () => io.disconnect();
  });
  let first = true;
  $effect(() => {
    void [wide.current, group, day];
    untrack(() => {
      void load(!first);
      first = false;
    });
  });

  // The clock moves the line and the bars once a minute. New programmes are fetched when the old ones run out.
  onMount(() => {
    const timer = setInterval(() => {
      if (document.hidden) return;
      now = Date.now();
      if (day && day <= now) day = 0;
      else if (view.kind === 'ready' && (wide.current ? !day && now - loadedAt > 3_000_000 : view.data.rows.some((r) => r.programs[0] && r.programs[0].endMs <= now))) void load(true);
    }, 60_000);
    return () => clearInterval(timer);
  });

  // A day from midnight on opens at the time it is now: that is where one was.
  let guide = $state<HTMLElement>();
  $effect(() => {
    if (!guide) return;
    const at = day;
    untrack(() => guide!.scrollTo({ left: at ? ((dayWindow(0, now).from - dayStart(now)) / 60_000) * perMinute(guide!) : 0 }));
  });
  // Of hundreds of channels only those near the window carry their programme: in steps of ten lines, well ahead of the scroll.
  let from = $state(0);
  let to = $state(40);
  function near() {
    const line = guide?.querySelector<HTMLElement>('.line');
    if (!guide || !line) return;
    const high = line.offsetHeight + parseFloat(getComputedStyle(line).marginBottom);
    const top = -guide.getBoundingClientRect().top / high;
    from = Math.max(0, Math.floor(top / 10) * 10 - 10);
    to = Math.ceil((top + window.innerHeight / high) / 10) * 10 + 20;
  }
  $effect(() => {
    if (guide) near();
  });
  /** Pixels of a minute, as the styles have it. */
  const perMinute = (el: HTMLElement) => parseFloat(getComputedStyle(el.querySelector('.ruler')!).width) / minutes;

  const watch = (c: LiveChannel) => goto(`${resolve('/play/[id]', { id: c.id })}?live=channel`);
  const failed = (e: unknown) => (e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : e instanceof ApiError && e.code === 'forbidden' ? t('Das darfst du nicht.') : t('Das hat nicht geklappt. Versuch es noch mal.'));
  async function star(id: string, on: boolean) {
    sheet = null;
    if (view.kind !== 'ready') return;
    const c = view.data.rows.find((r) => r.channel.id === id)?.channel;
    if (!c || c.favorite === on) return;
    const put = (v: boolean) => {
      if (view.kind !== 'ready') return;
      const { rows, groups } = view.data;
      view = { kind: 'ready', data: { ...view.data, groups: { ...groups, favorites: groups.favorites + (v ? 1 : -1) }, rows: rows.map((r) => (r.channel.id === id ? { ...r, channel: { ...r.channel, favorite: v } } : r)) } };
    };
    put(on);
    try {
      await v1.liveFavorite(id, on);
      toast(on ? t('{name} ist jetzt Favorit', { name: c.name }) : t('{name} ist kein Favorit mehr', { name: c.name }), 'star');
      if (group !== '*' || view.kind !== 'ready') return;
      if (view.data.groups.favorites < 1) group = '';
      else if (!on) view = { kind: 'ready', data: { ...view.data, rows: view.data.rows.filter((r) => r.channel.id !== id) } };
    } catch (e) {
      put(!on);
      toast(failed(e), 'warn');
    }
  }
  const starWord = (c: LiveChannel) => (c.favorite ? t('Aus Favoriten') : t('Zu Favoriten'));
  const menu = (el: HTMLElement, c: LiveChannel) =>
    openMenu(el, { title: c.name, rows: [{ n: 'play', label: t('Einschalten'), pick: () => void watch(c) }, { n: c.favorite ? 'close' : 'star', label: starWord(c), pick: () => void star(c.id, !c.favorite) }] });

  const dayName = (ms: number) => {
    const n = daysAway(ms, now);
    return n === 0 ? t('Heute') : n === 1 ? t('Morgen') : new Date(ms).toLocaleDateString(lang === 'de' ? 'de-DE' : 'en-US', { weekday: 'long' });
  };
  const days = $derived(view.kind === 'ready' ? daysAhead(view.data.info.guideToMs, now) : []);
  const pickDay = (el: HTMLElement) => openMenu(el, { title: t('Tag'), rows: [0, ...days].map((d) => ({ label: dayName(d || now), on: d === day, pick: () => (day = d) })) });
  const hours = (p: LiveProgram) => t('{from} bis {to}', { from: clockTime(p.startMs), to: clockTime(p.endMs) });

  /** The list of the guide says no more than the name; the words come with the sheet. */
  async function about(p: LiveProgram, channel: LiveChannel) {
    sheet = { p, channel };
    if (p.overview) return;
    const full = await v1.liveProgram(p.id).catch(() => null);
    if (full && sheet?.p.id === p.id) sheet = { p: full.program, channel };
  }
  const part = (p: LiveProgram) => [p.season ? `S${p.season}` : '', p.episode ? `F${p.episode}` : '', p.subtitle].filter(Boolean).join(' · ');
  const health = (c: LiveChannel) => (c.health === 'dead' ? t('antwortet nicht') : c.health === 'geo' ? t('nur in Deutschland') : '');

  const lead = $derived(view.kind === 'ready' ? view.data.rows[0]?.channel.logoUrl : undefined);
  let hue = $state<number | null>();
  $effect(() => {
    if (lead && hue === undefined) void tonesOf(engineUrl(lead)).then((l) => (hue = l[0] ?? null));
  });
</script>

<svelte:window onscroll={near} onresize={near} />
<svelte:head><title>{t('Live TV')} · Swiftly</title></svelte:head>

{#snippet bar(p: LiveProgram)}<span class="bar" aria-hidden="true"><i style="transform: scaleX({progress(p, now)})"></i></span>{/snippet}
{#snippet fav(c: LiveChannel)}<i class="fav">{#if c.favorite}<Sign n="star" />{/if}</i>{/snippet}

<Glow hue={view.kind === 'loading' || lead ? hue : null} />
<div class="content pad-top titled barrow live">
  <h1 class="said">{t('Live TV')}</h1>
  {#if view.kind === 'ready'}
    {@const { rows, groups } = view.data}
    <div class="s-chips tops">
      <Chip on={group === ''} onclick={() => (group = '')}>{t('Alle Sender')}</Chip>
      {#if groups.favorites > 0}<Chip n="star" on={group === '*'} onclick={() => (group = '*')}>{t('Favoriten')}</Chip>{/if}
      {#each groups.groups as g (g.name)}<Chip on={group === g.name} onclick={() => (group = g.name)}>{g.name}</Chip>{/each}
      {#if wide.current && days.length}<Chip n="cal" aria-haspopup="menu" onclick={(e) => pickDay(e.currentTarget)}>{dayName(day || now)}</Chip>{/if}
    </div>
    {#if wide.current}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <div class="guide" bind:this={guide} role="region" aria-label={t('Programm')} tabindex="0">
        <div style:--span={minutes}>
          <div class="ruler">{#each halfHours(span.from, span.to, day ? 0 : BEFORE + 8) as m (m.ms)}<span style:--a={m.at}>{clockTime(m.ms)}</span>{/each}</div>
          {#each rows as { channel: c, programs }, n (c.id)}
            {@const cells = (n < from || n > to ? [] : programs).map((p) => ({ p, b: cellBox(p, span.from, span.to, 1) })).filter((x) => x.b !== null)}
            <div class="line">
              <button type="button" class="chan" aria-label={t('{name} ansehen', { name: c.name })} use:hold={(el) => menu(el, c)} onclick={() => watch(c)}><ChannelLogo channel={c} /><span class="nm"><span>{c.name}</span>{#if health(c)}<small>{health(c)}</small>{/if}</span>{@render fav(c)}</button>
              {#each cells as { p, b } (p.id)}
                {@const on = onAir(p, now)}
                <button type="button" class="show s-c" class:on class:lead={on && !day} aria-label="{p.title}, {hours(p)}" style:--a={b!.left} style:--min={b!.width} use:hold={() => about(p, c)} onclick={() => (on ? void watch(c) : void about(p, c))}><span>{p.title}</span></button>
              {:else}
                {#if n >= from && n <= to}<button type="button" class="show s-c nope" class:lead={!day} onclick={() => watch(c)}><span>{t('Kein Programm')}</span></button>{/if}
              {/each}
            </div>
          {/each}
          {#if !day}<div class="now" style:--a={(now - span.from) / 60_000} aria-hidden="true"><b>{clockTime(now)}</b></div>{/if}
        </div>
      </div>
    {:else}
      <div class="chl">
        {#each rows as { channel: c, programs } (c.id)}
          {@const p = programs.find((x) => onAir(x, now))}
          <button type="button" class="chan" aria-label={[t('{name} ansehen', { name: c.name }), p?.title].filter(Boolean).join(', ')} use:hold={(el) => menu(el, c)} onclick={() => watch(c)}>
            <ChannelLogo channel={c} big />
            <span class="two">{#if p}<b>{p.title}</b><span>{[c.name, health(c) || t('Bis {time}', { time: clockTime(p.endMs) })].join(' · ')}</span>{@render bar(p)}{:else}<b>{c.name}</b><span>{health(c) || t('Kein Programm')}</span>{/if}</span>
            {@render fav(c)}
          </button>
        {/each}
      </div>
    {/if}
    {#if view.data.next}
      <div bind:this={tail}></div>
      {#if stuck}<button type="button" class="morelink" onclick={() => void more()}>{t('Nochmal versuchen')}</button>{/if}
    {/if}
  {:else}
    <StateView state={view} retry={() => load()}>
      {#snippet skeleton()}
        <div class="s-chips tops">{#each [0, 1, 2, 3] as n (n)}<span class="s-sk s-c wc"></span>{/each}</div>
        {#if wide.current}
          <div class="guide"><div style:--span={720}><div class="ruler"></div>{#each Array(8) as _, n (n)}<div class="line"><div class="chan"><span class="s-sk s-c wl"></span><span class="s-sk s-c wt"></span></div><span class="show s-sk s-c" style:--a={0} style:--min={60 + ((n * 35) % 90)}></span><span class="show s-sk s-c" style:--a={60 + ((n * 35) % 90)} style:--min={240}></span></div>{/each}</div></div>
        {:else}
          <div class="chl">{#each Array(8) as _, n (n)}<div class="chan"><span class="s-sk s-c wb"></span><span class="two"><span class="s-sk s-c wt"></span><span class="s-sk s-c wt"></span></span></div>{/each}</div>
        {/if}
      {/snippet}
      {#snippet empty()}<div class="s-page mid"><State n="livetv" title={t('Noch keine Sender')} text={t('Ein Administrator kann einen Tuner oder eine Senderliste hinzufügen.')} /></div>{/snippet}
    </StateView>
  {/if}
</div>

{#if sheet}
  {@const { p, channel: c } = sheet}
  {@const away = daysAway(p.startMs, now) > 0}
  <Sheet title={p.title} close={() => (sheet = null)}>
    <p class="s-say">{c.name} · {away ? `${dayName(p.startMs)} ` : ''}{hours(p)}</p>
    {#if onAir(p, now)}<div class="run">{@render bar(p)}</div>{/if}
    {#if part(p)}<p class="s-say">{part(p)}</p>{/if}
    {#if p.overview}<p class="s-say para">{p.overview}</p>{/if}
    <Row title={starWord(c)} n={c.favorite ? 'close' : 'star'} onclick={() => star(c.id, !c.favorite)} />
    {#if onAir(p, now)}<Row title={t('Einschalten')} n="play" onclick={() => watch(c)} />{/if}
    {#snippet end()}<button type="button" onclick={() => (sheet = null)}>{t('Fertig')}</button>{/snippet}
  </Sheet>
{/if}

<style>
  .live {
    gap: 0;
  }

  /* The paragraphs of the guide. */
  .para {
    white-space: pre-line;
  }

  /* The bar beside or below it says it. */
  .said {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }

  .tops {
    margin: 0 calc(-1 * var(--page-x));
    padding: var(--p-12) var(--page-x) 0;
  }

  /* One wide sheet that runs out at the right edge; the channels stay at the left. */
  .guide {
    position: relative;
    margin: var(--p-28) calc(-1 * var(--page-x)) 0 0;
    overflow: auto hidden;
    overscroll-behavior-x: contain;
    scrollbar-width: none;
  }

  .guide::-webkit-scrollbar {
    display: none;
  }

  .guide > div {
    --minute: var(--p-5);

    position: relative;
    width: calc(var(--p-156) + var(--minute) * var(--span));
  }

  .ruler {
    position: relative;
    height: var(--p-28);
    margin-left: var(--p-156);
    font-size: var(--p-13);
    line-height: var(--p-28);
    color: var(--color-text-tertiary);
    font-variant-numeric: tabular-nums;
  }

  .ruler span {
    position: absolute;
    left: calc(var(--minute) * var(--a));
    padding-left: var(--p-8);
  }

  /* Hundreds of channels: only those near the window are laid out and painted. */
  .line {
    position: relative;
    height: var(--p-76);
    margin-bottom: var(--p-4);
    content-visibility: auto;
    contain-intrinsic-size: auto var(--p-76);
  }

  .line .chan {
    position: sticky;
    left: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    gap: var(--p-8);
    width: var(--p-156);
    height: 100%;
    background: var(--color-surface-base);
    font-size: var(--p-13);
    line-height: var(--p-16);
    text-align: left;
  }

  .nm {
    flex: 1;
    min-width: 0;
  }

  .nm > * {
    display: -webkit-box;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  .nm small {
    font-size: var(--p-13);
    color: var(--color-text-tertiary);
  }

  .fav {
    --s: var(--p-14);

    flex: none;
    width: var(--p-14);
    color: var(--color-text-tertiary);
  }

  .line .fav {
    margin-right: var(--p-2);
  }

  .show {
    --r: var(--r-row);

    position: absolute;
    top: 0;
    left: calc(var(--p-156) + var(--minute) * var(--a));
    display: flex;
    align-items: center;
    width: calc(var(--minute) * var(--min) - var(--p-4));
    height: 100%;
    padding: 0 var(--p-8);
    overflow: hidden;
    background: var(--color-surface-group);
    font-size: var(--p-13);
    line-height: var(--p-16);
    text-align: left;
    color: var(--color-text-secondary);
    transition: background-color var(--time-quick);
  }

  .show span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .show.on {
    background: var(--color-surface-control);
    color: var(--color-text-on-glass);
  }

  /* The name of what runs (or that nothing is known) stands right of the line of the current time,
     also when it began a moment ago. */
  .show.lead {
    padding-left: max(var(--p-8), calc(var(--p-30) - var(--minute) * var(--a, 0)));
  }

  .show.nope {
    left: var(--p-156);
    width: calc(var(--minute) * var(--span));
    color: var(--color-text-tertiary);
  }

  .now {
    position: absolute;
    z-index: 1;
    top: 0;
    bottom: var(--p-4);
    left: calc(var(--p-156) + var(--minute) * var(--a));
    width: var(--p-2);
    margin-left: -1px;
    background: var(--accent-60);
    pointer-events: none;
  }

  .now b {
    position: absolute;
    top: var(--p-4);
    left: 50%;
    height: var(--p-20);
    padding: 0 var(--p-8);
    border-radius: var(--p-10);
    transform: translateX(-50%);
    background: var(--color-accent-base);
    color: var(--color-text-on-primary);
    font-size: var(--p-13);
    font-weight: 500;
    line-height: var(--p-20);
    font-variant-numeric: tabular-nums;
  }

  .chl {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    padding-top: var(--p-12);
  }

  .chl .chan {
    display: flex;
    align-items: center;
    gap: var(--p-12);
    height: var(--p-72);
    text-align: left;
    content-visibility: auto;
    contain-intrinsic-size: auto var(--p-72);
    -webkit-touch-callout: none;
  }

  .two {
    flex: 1;
    min-width: 0;
  }

  .two b,
  .two > span {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .two b {
    font-size: var(--p-15);
    font-weight: 600;
    line-height: var(--p-18);
    letter-spacing: 0.14px;
  }

  .two > span {
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-16);
    letter-spacing: 0.1px;
    color: var(--color-text-tertiary);
  }

  .bar {
    position: relative;
    display: block;
    height: var(--p-4);
    border-radius: var(--p-2);
    overflow: hidden;
    background: var(--white-28);
  }

  .two .bar {
    height: var(--p-3);
    margin-top: var(--p-6);
  }

  .run {
    padding: 0 var(--p-20) var(--p-16);
  }

  .mid {
    display: grid;
    min-height: calc(100dvh - var(--p-240));
    place-content: center;
  }

  .wc {
    flex: none;
    width: var(--p-100);
    height: var(--h-chip);
  }

  .wl {
    flex: none;
    width: var(--p-28);
    height: var(--p-28);
  }

  .wb {
    flex: none;
    width: var(--p-52);
    height: var(--p-52);
  }

  .wt {
    width: 60%;
    height: var(--p-12);
  }
</style>
