<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { MusicCover } from '../../api/music';
  import { t } from '../../i18n';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import Cover from './Cover.svelte';
  import Heart from './Heart.svelte';

  // The one frame of every music page with a head (app: WideDetailPage.swift): picture on the left, name, facts, the white button and the
  // actions beside it, the list below over the whole width. `wait`: its quiet shape while the page loads.
  type Props = { title?: string; cover?: MusicCover | null; round?: boolean; heart?: boolean; line?: Snippet; facts?: string; play?: () => void; shuffle?: () => void; keep?: { on: boolean; toggle: () => void }; more?: (b: HTMLElement) => void; wait?: boolean; children?: Snippet };
  let { title = '', cover, round = false, heart = false, line, facts = '', play, shuffle, keep, more, wait = false, children }: Props = $props();
</script>

<div class="content s-page s-detail" aria-busy={wait}>
  <header>
    <span class="s-art s-c" class:s-rnd={round} class:s-sk={wait}>{#if heart}<Heart />{:else if !wait}<Cover {cover} name={title} width={640} person={round} eager />{/if}</span>
    <div class="s-who">
      {#if wait}<span class="s-sk s-c s-name"></span><span class="s-sk s-c s-fact2"></span><span class="s-sk s-c s-press2"></span>
      {:else}
        <h1 data-name>{title}</h1>
        {#if line}<p class="s-by">{@render line()}</p>{/if}
        {#if facts}<p>{facts}</p>{/if}
        {#if play}
          <Btn n="play" full onclick={play}>{t('Abspielen')}</Btn>
          <div class="s-cols">
            {#if shuffle}<button type="button" class="s-col-btn" onclick={shuffle}><Sign n="shuffle" /><span>{t('Zufall')}</span></button>{/if}
            {#if keep}<button type="button" class="s-col-btn" aria-pressed={keep.on} onclick={keep.toggle}><Sign n={keep.on ? 'check' : 'plus'} /><span>{keep.on ? t('Gemerkt') : t('Merken')}</span></button>{/if}
            {#if more}<button type="button" class="s-col-btn" aria-haspopup="menu" aria-expanded="false" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /><span>{t('Mehr')}</span></button>{/if}
          </div>
        {:else if more}<div class="s-cols"><button type="button" class="s-col-btn" aria-haspopup="menu" aria-expanded="false" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /><span>{t('Mehr')}</span></button></div>{/if}
      {/if}
    </div>
  </header>
  {#if wait}<div class="s-songs" aria-hidden="true">{#each Array(8) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>
  {:else}{@render children?.()}{/if}
</div>
