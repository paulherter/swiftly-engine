<script lang="ts">
  import { resolve } from '$app/paths';
  import { v1 } from '../../api/client';
  import type { OutRow, OutSong } from '../../api/music';
  import { t } from '../../i18n';
  import { askRow, keptRow } from '../../state/out-row';
  import { hearing } from '../../state/song-asks.svelte';
  import Songs from './Songs.svelte';

  // What the world hears this week, the first five; "Alle" opens the whole list. What is here plays, the rest opens its sheet. The place is
  // kept while the first answer is on its way; without one the row goes.
  let row = $state.raw<OutRow<OutSong> | undefined>(keptRow('charts:week'));
  let quiet = $state(false);
  $effect(() => askRow<OutSong>('charts:week', () => hearing(() => v1.outCharts('week')), (r, done) => ((row = r), (quiet = done && !r.items.length))));
</script>

{#if !quiet}
  <section class="charts" aria-busy={!row?.items.length}>
    <div class="rail-head"><h2>{t('Charts')}</h2><span class="hint">{t('Weltweit viel gehört')}</span><div class="more"><a class="all" href={resolve('/music/charts')} aria-label="{t('Charts')}, {t('Alle')}">{t('Alle')} ›</a></div></div>
    {#if row?.items.length}<Songs mixed={row.items.slice(0, 5)} source="charts" />
    {:else}<div class="s-songs" aria-hidden="true">{#each Array(5) as _, i (i)}<div class="s-song-row"><span class="s-sk s-c s-bar"></span></div>{/each}</div>{/if}
  </section>
{/if}

<style>
  /* The rows ask how wide they are, to show the album beside the name. */
  .charts {
    container-type: inline-size;
  }
</style>
