<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { MusicCover } from '../../api/music';
  import { t } from '../../i18n';
  import Btn from '../../parts/Btn.svelte';
  import Sign from '../../parts/Sign.svelte';
  import Cover from './Cover.svelte';
  import Heart from './Heart.svelte';

  // The one frame of every music page with a head but an artist's (app: WideDetailPage.swift). A page wider than high: picture, name, facts, the white
  // button and the actions in a column as wide as the picture, the list beside it. Else the head stands on top, the words beside the
  // picture, the list below. `wait`: its quiet shape while the page loads.
  type Props = { title?: string; cover?: MusicCover | null; /** an outside picture */ url?: string; /** below the actions */ also?: Snippet; /** in place of the play button: what can be done with music that is not here */ act?: Snippet; moreWord?: string; heart?: boolean; line?: Snippet; facts?: string; play?: () => void; shuffle?: () => void; keep?: { on: boolean; toggle: () => void }; more?: (b: HTMLElement) => void; wait?: boolean; children?: Snippet };
  let { title = '', cover, url, also, act, moreWord, heart = false, line, facts = '', play, shuffle, keep, more, wait = false, children }: Props = $props();
</script>

<div class="content s-page s-detail" aria-busy={wait}>
  <div class="s-fold">
    <header>
      <span class="s-art s-c" class:s-sk={wait}>{#if heart}<Heart />{:else if !wait}<Cover {cover} {url} name={title} width={640} eager />{/if}</span>
      <div class="s-who">
        {#if wait}<span class="s-sk s-c s-name"></span><span class="s-sk s-c s-fact2"></span><span class="s-sk s-c s-press2"></span>
        {:else}
          <h1 data-name>{title}</h1>
          {#if line}<p class="s-by">{@render line()}</p>{/if}
          {#if facts}<p>{facts}</p>{/if}
          {@render act?.()}
          {#if play}
            <Btn n="play" full onclick={play}>{t('Abspielen')}</Btn>
            <div class="s-cols">
              {#if shuffle}<button type="button" class="s-col-btn" onclick={shuffle}><Sign n="shuffle" /><span>{t('Zufall')}</span></button>{/if}
              {#if keep}<button type="button" class="s-col-btn" aria-pressed={keep.on} onclick={keep.toggle}><Sign n={keep.on ? 'check' : 'plus'} /><span>{keep.on ? t('Gemerkt') : t('Merken')}</span></button>{/if}
              {#if more}<button type="button" class="s-col-btn" aria-haspopup="menu" aria-expanded="false" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /><span>{t('Mehr')}</span></button>{/if}
            </div>
          {:else if more && moreWord}<div class="s-cols"><button type="button" class="s-col-btn" onclick={(e) => more(e.currentTarget)}><Sign n="music" /><span>{moreWord}</span></button></div>
          {:else if more}<div class="s-cols"><button type="button" class="s-col-btn" aria-haspopup="menu" aria-expanded="false" onclick={(e) => more(e.currentTarget)}><Sign n="dots" /><span>{t('Mehr')}</span></button></div>{/if}
          {@render also?.()}
        {/if}
      </div>
    </header>
    <div class="s-list">
      {#if wait}<div class="s-songs" aria-hidden="true">{#each Array(8) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>
      {:else}{@render children?.()}{/if}
    </div>
  </div>
</div>
