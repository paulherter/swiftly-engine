<script lang="ts">
  // How one song ends and the next begins, and how the music sounds. Kept in this browser (like the volume).
  import { t } from '#lib/i18n';
  import { EQ_MAX_DB, EQ_MIN_DB, EQ_PRESETS, bandsOf, type EqPreset } from '#lib/music-eq';
  import { CROSSFADE_CHOICES } from '#lib/music-handover';
  import Cells from '#lib/parts/Cells.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { music } from '#lib/state/music-player.svelte';

  const NAMES: Record<EqPreset, string> = { off: t('Aus'), bass: t('Bass'), treble: t('Höhen'), voice: t('Stimme'), loud: t('Lauter Abend'), custom: t('Eigene') };
  const BANDS = [t('Tiefe Töne'), t('Untere Mitte'), t('Mitte'), t('Obere Mitte'), t('Hohe Töne')];

  function pick(preset: EqPreset) {
    // "Eigene" starts from the curve that sounds now, so the sliders open where the ear already is.
    const custom = preset === 'custom' && !music.eq.custom.some((g) => g !== 0) ? bandsOf(music.eq) : music.eq.custom;
    music.setEq({ preset, custom });
  }
  function band(i: number, db: number) {
    const custom = [...music.eq.custom];
    custom[i] = db;
    music.setEq({ preset: 'custom', custom });
  }
</script>

<Cells title={t('Musik')}>
  <Choice n="music" title={t('Überblenden')} level list={CROSSFADE_CHOICES.map((n) => [n, n === 0 ? t('Aus') : t('{n} Sekunden', { n })])} value={music.crossfadeSec} change={(n) => music.setCrossfade(n)} />
  <Choice n="sliders" title={t('Klang')} list={EQ_PRESETS.map((p) => [p, NAMES[p]])} value={music.eq.preset} change={pick} />
  {#if music.eq.preset === 'custom'}
    <div class="s-cell s-bare eq">
      {#each bandsOf(music.eq) as db, i (i)}
        <label>
          <output>{t('{n} dB', { n: db > 0 ? `+${db}` : db })}</output>
          <input type="range" min={EQ_MIN_DB} max={EQ_MAX_DB} step="1" value={db} aria-label={BANDS[i]} oninput={(e) => band(i, Number(e.currentTarget.value))} />
          <span>{BANDS[i]}</span>
        </label>
      {/each}
    </div>
  {/if}
</Cells>

<style>
  label {
    flex: 1;
    min-width: 0;
    display: grid;
    justify-items: center;
    gap: var(--p-4);
    font-size: var(--p-12);
    line-height: var(--p-16);
    color: var(--color-text-secondary);
  }

  output {
    font-variant-numeric: tabular-nums;
  }

  label span {
    min-height: var(--p-32); /* two lines for every band, so all sliders stand at the same height */
    text-align: center;
  }

  input {
    width: 100%;
    min-height: var(--p-44);
    accent-color: var(--color-accent-base);
    touch-action: pan-y;
  }
</style>
