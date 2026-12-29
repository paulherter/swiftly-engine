<script lang="ts">
  import type { ArtistPage } from '../../api/music';
  import { t } from '../../i18n';

  // The text about an artist: three lines, "Mehr" opens the rest. Under it who wrote it and who took the picture, with their licences.
  let { d }: { d: ArtistPage } = $props();
  let open = $state(false);
  let long = $state(false);
  let text: HTMLElement | undefined = $state();
  $effect(() => {
    void d;
    if (!text) return;
    const look = () => !open && text && (long = text.scrollHeight > text.clientHeight + 1);
    const seen = new ResizeObserver(look);
    seen.observe(text);
    return () => seen.disconnect();
  });
</script>

{#snippet credit(what: string, who: string, licence: string, href: string)}
  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
  <span>{what}: <a {href} target="_blank" rel="noreferrer">{who}</a>{licence ? `, ${licence}` : ''}</span>
{/snippet}

<section class="s-about">
  <div class="rail-head"><h2>{t('Über {name}', { name: d.artist.name })}</h2></div>
  {#if d.overview}
    <p class:s-short={!open} bind:this={text}>{d.overview}</p>
    {#if long || open}<button type="button" aria-expanded={open} onclick={() => (open = !open)}>{open ? t('Weniger') : t('Mehr')}</button>{/if}
  {/if}
  {#if (d.overview && d.overviewSource) || d.pictureCredit}
    <small>
      {#if d.overview && d.overviewSource}{@render credit(t('Text'), d.overviewSource.name, d.overviewSource.license, d.overviewSource.url)}{/if}
      {#if d.pictureCredit}{@render credit(t('Bild'), d.pictureCredit.author ?? 'Wikimedia Commons', d.pictureCredit.license, d.pictureCredit.sourceUrl)}{/if}
    </small>
  {/if}
</section>
