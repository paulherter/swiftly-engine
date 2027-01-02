<script lang="ts">
  import { t } from '../../i18n';
  import Sign from '../../parts/Sign.svelte';
  import { music } from '../../state/music-player.svelte';

  // The two small buttons beside play in the head of a music page: mixed, and the heart of the liked songs for the whole page.
  type Props = { source?: string; shuffle?: () => void; keep?: { on: boolean; toggle: () => void }; /** on a ground of their own, in the row of an artist */ solid?: boolean };
  let { source = '', shuffle, keep, solid = false }: Props = $props();
  const busy = $derived(music.starting(source, true));
  const cls = $derived(solid ? 's-col-btn s-c s-press' : 's-col-btn');
</script>

{#if shuffle}<button type="button" class={cls} aria-busy={busy || undefined} onclick={shuffle}>{#if busy}<i class="s-spin s-dark" aria-hidden="true"></i>{:else}<Sign n="shuffle" />{/if}<span>{t('Zufall')}</span></button>{/if}
{#if keep}<button type="button" class={cls} aria-pressed={keep.on} onclick={keep.toggle}><Sign n={keep.on ? 'heartF' : 'heart'} /><span>{t('Favorit')}</span></button>{/if}
