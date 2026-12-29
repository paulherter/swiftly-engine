<script lang="ts">
  import { buildPage, type MenuInput, type Row } from '../menus';
  import { SUB_SCALE } from '../subsize';
  import { RAISE_PERCENT, lookVars } from '../sublook';
  import { cueFontPx } from '../cuebox';
  import picture from './subtitle-preview.jpg';
  import { t } from '#lib/i18n';

  // "Untertitel-Aussehen" (app: MenuRows.swift `MenuCapsuleRow`, PlayerMenuLayer.swift, SubtitlePreview.swift): each choice as its own
  // capsule, beside them the example picture. Its text keeps the proportion it has on the film.
  let { input, onpick }: { input: MenuInput; onpick: (id: string) => void } = $props();
  const groups = $derived((['subsize', 'subcolour', 'subbg', 'subpos'] as const).map((l) => buildPage(l, input, t)));
  const checks = (rows: Row[]) => rows.filter((r): r is Extract<Row, { kind: 'check' }> => r.kind === 'check');

  let wide = $state(0);
  let high = $state(0);
  const film = $derived({ width: wide, height: Math.min(high, (wide * 9) / 16) });
  const lift = $derived(input.subLook.position === 'raised' ? RAISE_PERCENT : 0);
  // The picture stands for a part of the film, so its text is a little smaller than there.
  const part = $derived({ width: film.width * 0.62, height: Math.max(300, film.height * 0.62) });
  const look = $derived(Object.entries({ ...lookVars(input.subLook), '--font': `${cueFontPx(part, SUB_SCALE[input.subSize])}px`, '--lift': `${lift}%` }).map(([k, v]) => `${k}: ${v}`).join('; '));
</script>

<svelte:window bind:innerWidth={wide} bind:innerHeight={high} />

<div class="scroll" data-scrolls>
  <div class="pair">
    <div class="groups">
      {#each groups as g (g.level)}
        <div role="radiogroup" aria-label={g.title}>
          <h3>{g.title}</h3>
          <div class="row">
            {#each checks(g.rows) as r (r.id)}
              <button class:on={r.on} role="radio" aria-checked={r.on} onclick={() => onpick(r.id)}>{r.label}</button>
            {/each}
          </div>
        </div>
      {/each}
    </div>
    <div class="example" role="img" aria-label={t('Vorschau')} style={look}>
      <img src={picture} alt="" />
      <p><span>{t('Hörst du das auch?')}</span><br /><span>{t('Da hinten am See.')}</span></p>
    </div>
  </div>
</div>

<style>
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    scrollbar-width: none;
    touch-action: pan-y;
  }
  .pair {
    display: flex;
    min-height: 100%;
    align-content: center;
    flex-wrap: wrap;
    align-items: center;
    justify-content: center;
    gap: var(--player-menu-column);
  }
  .groups {
    display: flex;
    flex-direction: column;
    gap: var(--space-tight-mid);
    width: min(var(--player-menu-look), 100%);
  }
  h3 {
    margin: 0 0 var(--space-chip-gap);
    font-size: var(--player-segment-type);
    line-height: var(--space-4);
    font-weight: 400;
    color: var(--color-text-tertiary);
  }
  .row {
    display: flex;
    gap: var(--space-snug);
  }
  /* Equal widths; a longer word takes the room it needs. */
  .row button {
    flex: 1 1 0;
    min-width: max-content;
    height: var(--player-segment);
    padding: 0 var(--space-nudge);
    border-radius: var(--radius-pill);
    background: var(--color-surface-control);
    font-size: var(--player-menu-type);
    font-weight: 600;
    text-align: center;
    color: var(--color-text-secondary);
    transition:
      background-color var(--motion-select),
      transform var(--motion-press);
  }
  .row button:active {
    transform: scale(0.97);
  }
  .row .on {
    background: var(--color-text-primary);
    color: var(--color-text-on-primary);
  }
  .row button:focus-visible {
    outline: 2px solid var(--color-accent-base);
    outline-offset: 2px;
  }
  .example {
    position: relative;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    width: min(var(--player-menu-look), 100%);
    min-height: calc(min(var(--player-menu-look), 100vw - 2 * var(--player-side)) * 9 / 16);
    border-radius: var(--radius-wide-phone);
    overflow: hidden;
  }
  .example img {
    position: absolute;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .example p {
    position: relative;
    margin: 1em 0 calc(var(--space-4) + var(--lift) * 9 / 16);
    font-size: var(--font);
    line-height: 1.3;
    font-weight: 500;
    text-align: center;
    color: var(--sub-color);
    text-shadow: var(--sub-shadow);
    -webkit-text-stroke: 0.06em var(--player-outline);
    paint-order: stroke fill;
  }
  .example span {
    padding: 0.05em 0.4em;
    background: var(--sub-bg);
    -webkit-box-decoration-break: clone;
    box-decoration-break: clone;
  }
  @media (prefers-reduced-motion: reduce) {
    .row button:active {
      transform: none;
    }
  }
</style>
