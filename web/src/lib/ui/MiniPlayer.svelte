<script lang="ts">
  // What plays on another device of this person: a bar under the page in a wide window, a capsule above the tab bar on a phone.
  // A tap on the capsule opens it large. Sizes: MINI-PLAYER.md of the draft.
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { v1 } from '../api/client';
  import { remoteApi } from '../api/remote';
  import { seriesOf } from '../api/series';
  import type { Item } from '../api/types';
  import { clock, episodeCode, hasPicture, type SeriesRef } from '../home-rules';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import Sign from '../parts/Sign.svelte';
  import Slide from '../parts/Slide.svelte';
  import { toast } from '../parts/toast';
  import { deviceSign } from '../remote-rules';
  import { remote } from '../state/remote.svelte';
  import Art from './Art.svelte';
  import RemotePlayer from './RemotePlayer.svelte';

  // What was there last stays on while the bar slides away.
  let shown = $state<{ id: string; name: string; text: string; device: string; sign: ReturnType<typeof deviceSign>; art: { id: string; rev?: number; wide: boolean; tall: boolean } | null; run: number } | null>(null);
  let wide = $state(true);
  let large = $state(false);
  let pulled = $state<number | null>(null);
  const on = $derived(!!remote.playing);
  const paused = $derived(remote.playing?.paused ?? true);
  const run = $derived(remote.playing?.runtimeMs ?? shown?.run ?? 0);
  const at = $derived(pulled !== null ? pulled * run : remote.place);

  $effect(() => {
    const q = matchMedia('(min-width: 760px)');
    const set = () => ((wide = q.matches), wide && (large = false));
    set();
    q.addEventListener('change', set);
    return () => q.removeEventListener('change', set);
  });
  $effect(() => {
    if (!on) large = false;
  });

  const itemId = $derived(remote.playing?.itemId);
  let known = $state.raw<{ item: Item; series?: SeriesRef } | null>(null);
  $effect(() => {
    const id = itemId;
    if (!id || known?.item.id === id) return;
    let live = true;
    v1.item(id)
      .then(async (item) => ({ item, series: (await seriesOf([item]))[item.id] }))
      .then((k) => live && (known = k))
      .catch(() => undefined);
    return () => (live = false);
  });
  $effect(() => {
    const [d, p] = [remote.device, remote.playing];
    if (!d || !p) return;
    const k = known?.item.id === p.itemId ? known : null;
    const of = k?.series ?? k?.item;
    const name = k?.series ? `${k.series.title}${episodeCode(k.item) && ` · ${episodeCode(k.item)}`}` : (k?.item.title ?? p.title ?? '');
    shown = { id: p.itemId, name, text: d.deviceName, device: d.id, sign: deviceSign(d), art: of ? { id: of.id, rev: of.rev, wide: hasPicture(of.images, 'backdrop'), tall: hasPicture(of.images, 'primary') } : null, run: p.runtimeMs ?? k?.item.runtimeMs ?? 0 };
  });

  const say = (job: Promise<unknown>) => void job.catch(() => toast(t('{name} antwortet nicht', { name: shown?.text ?? '' }), 'warn'));
  /** The other device stops, then this browser goes on at the same place: never both at once. */
  async function here() {
    if (!shown) return;
    const [id, device, ms] = [shown.id, shown.device, Math.round(remote.place)];
    large = false;
    // A device that does not answer does not hold the film back.
    const stopped = remoteApi.stop(device).then((r) => {
      if (!r.delivered) throw new Error('not delivered');
    });
    say(stopped);
    await Promise.race([stopped.catch(() => undefined), new Promise((r) => setTimeout(r, 2000))]);
    await goto(resolve('/play/[id]', { id }) + `?start=${ms}`);
  }
</script>

{#snippet moves()}
  <div class="s-moves">
    <button type="button" class="s-b" aria-label={t('10 Sekunden zurück')} onclick={() => say(remote.seek(remote.place - 10_000))}><Sign n="ccw" ten /></button>
    <button type="button" class="s-b s-go" aria-label={paused ? t('Abspielen') : t('Pause')} onclick={() => say(remote.toggle())}><Sign n={paused ? 'play' : 'pause'} /></button>
    <button type="button" class="s-b" aria-label={t('10 Sekunden vor')} onclick={() => say(remote.seek(remote.place + 10_000))}><Sign n="cw" ten /></button>
  </div>
{/snippet}
{#snippet time()}
  <div class="s-time">
    <span data-most={clock(run)}>{clock(at)}</span>
    {#if run > 0}
      <Slide label={t('Abspielstelle')} value={remote.place / run} say={(v) => clock(v * run)} step={10_000 / run} onmove={(v) => (pulled = v)} onset={(v) => say(remote.seek(v * run))} />
      <span data-most="−{clock(run)}">−{clock(run - at)}</span>
    {/if}
  </div>
{/snippet}
{#snippet who()}
  <span class="s-cov" class:s-c={wide}>{#if shown?.art}<Art id={shown.art.id} kind={shown.art.wide ? 'backdrop' : 'primary'} has={shown.art.wide || shown.art.tall} width={240} rev={shown.art.rev} symbol="film" eager />{/if}</span>
  <span class="s-two"><b>{shown?.name}</b><span>{#if shown}<Sign n={shown.sign} />{/if}{shown?.text}</span></span>
{/snippet}

{#if shown}
  <div class="s-mini s-glass {wide ? 's-bar-m' : 's-cap-m'}" class:s-off={!on} role="group" aria-label={t('Mini-Player')} inert={!on}>
    {#if wide}
      <div class="s-who">{@render who()}</div>
      <div class="s-play">{@render moves()}{@render time()}</div>
      <div class="s-end"><Btn n="laptop" compact aria-label={t('Hier weiterschauen')} onclick={here}><span class="s-long">{t('Hier weiterschauen')}</span></Btn></div>
    {:else}
      <button type="button" class="s-who" aria-label="{shown.name}, {shown.text}" onclick={() => (large = true)}>{@render who()}</button>
      {@render moves()}
    {/if}
  </div>
  {#if on}<div class="s-mini-room" aria-hidden="true"></div>{/if}
  {#if large}<RemotePlayer name={shown.name} device={shown.text} sign={shown.sign} art={shown.art} {moves} {time} {here} close={() => (large = false)} />{/if}
{/if}
