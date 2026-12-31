<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { MusicCover } from '../../api/music';
  import { imageUrl } from '../../api/client';
  import { t } from '../../i18n';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import { softKnown, softOf } from '../../soft-picture';
  import { nowShown, wasShown } from '../../state/pictures';
  import Cover from './Cover.svelte';

  // The page of an artist, the same whether they are here or not: a head over the whole width with the round picture, the name and one row
  // of buttons, below it the rows. Behind the head lies the wide picture of the artist, without one their own picture so soft that only its
  // colours are left, without any a quiet colour. It is as high as ever whatever comes: only what lies behind changes.
  type Props = { title?: string; cover?: MusicCover | null; /** an outside picture */ url?: string; /** where the wide one may be */ wide?: string; facts?: string; play?: () => void; shuffle?: () => void; keep?: { on: boolean; toggle: () => void }; /** at the end of the row: what is missing can be asked for */ ask?: Snippet; wait?: boolean; children?: Snippet };
  let { title = '', cover, url, wide, facts = '', play, shuffle, keep, ask, wait = false, children }: Props = $props();
  const SIZE = 320;
  const own = $derived(url ?? (cover ? imageUrl(cover.itemId, 'primary', SIZE, cover.tag) : ''));
  let soft = $state('');
  let bare = $state(false);
  $effect(() => {
    const u = own;
    const had = softKnown(u);
    soft = had;
    bare = !u && !wait;
    if (u && !had)
      void softOf(u).then((s) => {
        if (u !== own) return;
        soft = s;
        bare = !s;
      });
  });
  let failed = $state('');
  let shown = $state('');
  const there = $derived(!!wide && (shown === wide || wasShown(wide)));
  const hue = $derived([...title].reduce((n, c) => (n * 31 + (c.codePointAt(0) ?? 0)) % 360, 7));
</script>

<div class="content s-page s-detail s-star" aria-busy={wait}>
  <div class="s-wide" aria-hidden="true">
    {#if bare}<i style:background-color="hsl({hue} 30% 30%)"></i>{/if}
    {#if soft}{#key soft}<img class="loaded" src={soft} alt="" />{/key}{/if}
    {#if wide && failed !== wide}{#key wide}<img class="s-own" class:loaded={there} class:s-now={there && shown !== wide} src={wide} alt="" decoding="async" draggable="false" onload={() => (shown = nowShown(wide))} onerror={() => (failed = wide)} />{/key}{/if}
  </div>
  <header>
    <div class="s-name-row">
      <span class="s-art s-rnd s-c" class:s-sk={wait}>{#if !wait}<Cover {cover} {url} name={title} width={SIZE} person eager />{/if}</span>
      <div>
        {#if wait}<span class="s-sk s-c s-name"></span><span class="s-sk s-c s-fact2"></span>
        {:else}<h1 data-name>{title}</h1><p>{facts}</p>{/if}
      </div>
    </div>
    <div class="s-acts">
      {#if wait}<span class="s-sk s-c s-press2"></span>
      {:else}
        {#if play}<Btn n="play" onclick={play}><span class="s-w">{t('Abspielen')}</span></Btn>{/if}
        {#if play && shuffle}<button type="button" class="s-col-btn s-c s-press" onclick={shuffle}><Sign n="shuffle" /><span>{t('Zufall')}</span></button>{/if}
        {#if keep}<button type="button" class="s-col-btn s-c s-press" aria-pressed={keep.on} onclick={keep.toggle}><Sign n={keep.on ? 'check' : 'plus'} /><span>{keep.on ? t('Gemerkt') : t('Merken')}</span></button>{/if}
        {@render ask?.()}
      {/if}
    </div>
  </header>
  <div class="s-list">
    {#if wait}<div class="s-songs" aria-hidden="true">{#each Array(8) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>
    {:else}{@render children?.()}{/if}
  </div>
</div>
