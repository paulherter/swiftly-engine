<script lang="ts">
  import Sign from '#lib/parts/Sign.svelte';
  import type { Snippet } from 'svelte';
  import { t } from '../i18n';

  let { title, hint = '', sub = '', href = '', shape = 'poster', all = '', children }: { title: string; hint?: string; /** a quiet line under the title */ sub?: string; /** the title leads somewhere */ href?: string; /** where "Alle" leads */ all?: string; shape?: 'poster' | 'land' | 'small' | 'extra' | 'folks' | 'cover'; children: Snippet } = $props();
  let track: HTMLElement | undefined = $state();
  let atStart = $state(true);
  let atEnd = $state(false);

  function update() {
    if (!track) return;
    atStart = track.scrollLeft <= 2;
    atEnd = track.scrollLeft + track.clientWidth >= track.scrollWidth - 2;
  }
  function page(dir: number) {
    track?.scrollBy({ left: dir * track.clientWidth, behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
  }
  $effect(() => {
    track;
    update();
  });
</script>

<section class="rail">
  <div class="rail-head">
    <h2>{#if href}<a {href}>{title}<Sign n="right" s={12} /></a>{:else}{title}{/if}</h2>
    {#if hint}<span class="hint">{hint}</span>{/if}
    <div class="more">
      {#if !(atStart && atEnd)}
        <button class="arrow s-glass" aria-label={t('Zurück')} disabled={atStart} onclick={() => page(-1)}><Sign n="left" s={14} /></button>
        <button class="arrow s-glass" aria-label={t('Weiter')} disabled={atEnd} onclick={() => page(1)}><Sign n="right" s={14} /></button>
      {/if}
      {#if all}<a class="all" href={all} aria-label="{title}, {t('Alle')}">{t('Alle')} ›</a>{/if}
    </div>
  </div>
  {#if sub}<p class="railsub">{sub}</p>{/if}
  <div class="track {shape}" bind:this={track} onscroll={update}>
    {@render children()}
  </div>
</section>
