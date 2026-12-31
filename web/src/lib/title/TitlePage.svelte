<script lang="ts">
  // The page of one thing with a name: film, series, collection, playlist, person. The picture runs out softly at the top
  // right, the page is tinted in its hue, the words start at half its height (HeroHeader.swift, SeriesPageFrame.swift).
  import type { Snippet } from 'svelte';
  import Sign, { type SignName } from '../parts/Sign.svelte';
  import Art from '../ui/Art.svelte';
  import Glow from '../ui/Glow.svelte';
  import { imageUrl, type Marked } from '../api/client';
  import { sharpWidth } from '../detail-rules';
  import { HERO_SHARE } from './detail';
  import { tonesOf } from '../image-tone';
  import { frame } from '../state/frame.svelte';
  import { leaves, plain, stands } from '../state/ground.svelte';
  import { t } from '../i18n';

  type Picture = { id: string; kind: 'backdrop' | 'primary'; of: Marked };
  type Props = { name: string; meta?: string; picture: Picture | null; /** the wide picture of a title that is not here, by its address */ wide?: string | null; facts?: { n?: SignName; /** the colour of a dot before the word */ dot?: string; text: string }[]; /** the hue (degrees) of a title that has no picture here */ tint?: number | null; act?: Snippet; text?: string; credit?: Snippet; /** a person: the round picture over the name instead of a wide one, and the soft light of a root page */ face?: Snippet; light?: { id?: string; of?: Marked; hue?: number } | null; /** a second quiet line */ more?: string; /** a rail follows the words directly */ tight?: boolean; children?: Snippet };
  let { name, meta = '', picture, wide = null, facts = [], tint = null, act, text = '', credit, face, light = null, more = '', tight = false, children }: Props = $props();

  // The bar above shows the name once this one has scrolled away.
  $effect(() => {
    frame.title = name;
    return () => (frame.title = '');
  });

  let found = $state<number | null>();
  /** the wide picture that has loaded */
  let drawn = $state<string | null>(null);
  const hue = $derived(found ?? tint);
  const key = $derived(picture ? imageUrl(picture.id, picture.kind, 64, picture.of) : '');
  $effect(() => {
    const k = key;
    if (!k) return void (found = null); // no picture to ask
    void tonesOf(k).then((l) => k === key && (found = l[0] ?? null));
  });

  // The ground in the hue of the picture; until the picture has told it, what is there stays.
  stands(() => {
    if (face && !picture && !wide) return light ? undefined : plain; // <Glow> below speaks for it
    if (found === undefined && tint === null) return undefined;
    return hue === null ? plain : { kind: 'tone', hue };
  });

  // Three lines of the description, "Mehr" opens the rest. The height runs from where it is on screen, so a second press turns it round.
  let words: HTMLElement | undefined = $state();
  let open = $state(false);
  let clipped = $state(false);
  let anim: Animation | undefined;
  $effect(() => {
    void text;
    open = false;
    anim?.cancel();
    if (!words) return;
    const el = words;
    const seen = new ResizeObserver(() => !open && (clipped = el.scrollHeight - el.clientHeight > 1));
    seen.observe(el);
    return () => seen.disconnect();
  });
  function toggle() {
    if (!words) return;
    const from = words.getBoundingClientRect().height;
    anim?.cancel();
    open = !open;
    words.classList.toggle('open', open);
    const to = words.getBoundingClientRect().height;
    if (from === to || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    anim = words.animate([{ height: `${from}px` }, { height: `${to}px` }], { duration: 280, easing: 'cubic-bezier(0.23, 1, 0.32, 1)' });
  }
</script>

<div class="det s-page">
  {#if picture}
    {#key picture.id}<div use:leaves class="art"><Art id={picture.id} kind={picture.kind} width={sharpWidth(HERO_SHARE)} of={picture.of} eager priority /></div>{/key}
  {:else if wide}
    {#key wide}<div use:leaves class="art"><img class:loaded={drawn === wide} src={wide} alt="" decoding="async" onload={() => (drawn = wide)} /></div>{/key}
  {:else if face}
    {#if light}<Glow id={light?.id} of={light?.of} hue={light?.hue} />{/if}
  {:else if hue !== null}
    <div use:leaves class="art" style:background="radial-gradient(90% 110% at 75% 0, hsl({hue} 30% 30% / 0.7), transparent)"></div>
  {/if}
  <div class="txt" class:tight class:faced={face}>
    {#if face}<span class="s-face face">{@render face()}</span>{/if}
    <h1 class="name" data-name>{name}</h1>
    {#if meta}<p class="line">{meta}</p>{/if}
    {#if more}<p class="line">{more}</p>{/if}
    {#if facts.length}<div class="s-facts facts">{#each facts as f (f.text)}<span class="s-fact s-c">{#if f.dot}<i class="s-dot" style:--dot={f.dot}></i>{:else if f.n}<Sign n={f.n} />{/if}{f.text}</span>{/each}</div>{/if}
    {#if act}<div class="doing">{@render act()}</div>{/if}
    {#if text}
      <p class="about" bind:this={words}>{text}</p>
      {#if clipped || open}<button class="morebtn" type="button" aria-expanded={open} onclick={toggle}>{open ? t('Weniger') : t('Mehr')}</button>{/if}
    {/if}
    {#if credit}<p class="credit">{@render credit()}</p>{/if}
  </div>
  <div class="below">{@render children?.()}</div>
</div>

<style>
  .det {
    position: relative;
    min-height: 100dvh;
    padding-bottom: var(--p-130);
    overflow: clip;
  }

  .art {
    position: absolute;
    inset: 0 0 auto auto;
    width: 62%;
    aspect-ratio: 16 / 9;
    overflow: hidden;
    mask-image: var(--gradient-hero-mask);
    pointer-events: none;
  }

  .art :global(img) {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
    object-position: 50% 0;
    opacity: 0;
    transition: opacity var(--time-standard) var(--ease-spring);
  }

  /* It comes in over the colour of the page. Its own mean colour in its place would be a bright field until it is there. */
  .art :global(img.loaded) {
    opacity: 1;
  }

  .txt {
    position: relative;
    padding: calc(62% * 9 / 32 - var(--p-3)) var(--page-x) var(--p-28);
  }

  .txt.tight {
    padding-bottom: var(--p-15);
  }

  .faced {
    padding-top: var(--p-100);
  }

  .face {
    --f: var(--p-140);
    --s: var(--p-52);
  }

  .faced .name {
    margin-top: var(--p-20);
  }

  /* a life takes more words than a film */
  .faced .about {
    -webkit-line-clamp: 8;
    line-clamp: 8;
  }

  .name {
    max-width: var(--p-680);
    margin: 0;
    font-size: var(--p-28);
    font-weight: 700;
    line-height: var(--p-32);
    letter-spacing: -0.4px;
    text-wrap: balance;
    overflow-wrap: anywhere;
  }

  .line {
    margin: var(--p-7) 0 0;
    font-size: var(--p-12);
    line-height: var(--p-15);
    letter-spacing: 0.05px;
    color: var(--color-text-secondary);
  }

  .facts {
    margin-top: var(--p-21);
  }

  .doing {
    display: grid;
    gap: var(--p-16);
    width: var(--p-350);
    max-width: 100%;
    margin-top: var(--p-20);
  }

  .about {
    display: -webkit-box;
    max-width: var(--p-620);
    margin: var(--p-28) 0 0;
    overflow: hidden;
    line-height: var(--p-21);
    text-wrap: pretty;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
  }

  .about:global(.open) {
    display: block;
  }

  .morebtn {
    height: var(--p-32);
    font-size: var(--p-13);
    font-weight: 600;
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .credit {
    margin: var(--p-8) 0 0;
    font-size: var(--p-12);
    line-height: var(--p-15);
    color: var(--color-text-secondary);
  }

  .credit :global(b) {
    font-weight: 400;
    color: var(--color-text-primary);
  }

  .below {
    position: relative;
    padding: 0 var(--page-x);
  }

  .below > :global(.rail) {
    margin-top: var(--p-20);
  }

  .below > :global(.rail + .rail) {
    margin-top: var(--p-36);
  }

  .below > :global(.pgrid) {
    margin-top: var(--p-8);
  }

  .below > :global(.s-ptabs) {
    margin-inline: calc(-1 * var(--ring));
  }

  @media (min-width: 760px) and (orientation: portrait) {
    .art {
      width: 80%;
    }

    .txt {
      padding-top: calc(80% * 9 / 32 - var(--p-3));
    }

    .faced {
      padding-top: var(--p-100);
    }
  }

  @media (max-width: 759px) {
    .facts {
      flex-wrap: wrap;
    }

    .det {
      padding-bottom: calc(var(--p-170) + env(safe-area-inset-bottom));
    }

    .art {
      width: 100%;
      height: var(--p-350);
      aspect-ratio: auto;
      mask-image: linear-gradient(var(--color-surface-base) 45%, var(--black-70) 62%, var(--black-22) 84%, transparent);
    }

    .txt {
      padding-top: var(--p-262);
    }

    .faced {
      padding-top: var(--p-84);
    }

    .doing {
      width: 100%;
    }
  }
</style>
