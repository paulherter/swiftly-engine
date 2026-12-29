<script lang="ts">
  import { t } from '../i18n';
  import Row from '../parts/Row.svelte';
  import { episodesText, flipIn, seasonName, type SeasonPick } from '../requests';

  // The seasons of a series to tick. One that is there or asked for says so and stays as it is.
  let { list, picked = $bindable() }: { list: SeasonPick[]; picked: number[] } = $props();
</script>

{#each list as s (s.number)}
  {@const fixed = s.mark === 'have' || s.mark === 'asked'}
  <Row kind="pick" title={seasonName(s.number)} sub={s.mark === 'part' ? t('{n} von {total} da', { n: s.have, total: s.episodes }) : episodesText(s.episodes)} on={picked.includes(s.number)} disabled={fixed} value={fixed ? (s.mark === 'have' ? t('Da') : t('Angefragt')) : undefined} onclick={() => (picked = flipIn(picked, s.number))} />
{/each}
