<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Segs from '#lib/parts/Segs.svelte';
  import { lookPatch } from '#lib/player/look-account';
  import { RAISE_PERCENT, SUB_RGB, lookVars, writeSubLook, type SubColour, type SubLook, type SubPosition } from '#lib/player/sublook';
  import { writeSubSize, type SubSize } from '#lib/player/subsize';
  import picture from '#lib/player/ui/subtitle-preview.jpg';
  import { STANDARD, lookNow, ownLook } from '#lib/settings/look';
  import { mine } from '#lib/settings/mine.svelte';
  import Wait from '#lib/settings/Wait.svelte';

  const PX: Record<SubSize, number> = { small: 20, normal: 26, large: 34, xlarge: 34 };
  const LETTER: Record<SubSize, number> = { small: 11, normal: 15, large: 19, xlarge: 19 };
  const sizes: [SubSize, string][] = [['small', t('Klein')], ['normal', t('Normal')], ['large', t('Groß')]];
  const colours: [SubColour, string][] = [['white', t('Weiß')], ['yellow', t('Gelb')], ['grey', t('Grau')]];
  const places: [SubPosition, string][] = [['bottom', t('Unten')], ['raised', t('Höher')]];

  /** The account and this browser hold the same: the player starts with the browser's while the server is asked. */
  async function set(change: { size?: SubSize; look?: Partial<SubLook> }) {
    const was = lookNow(mine.data ?? {});
    const keep = (s: SubSize, l: SubLook) => (writeSubSize(s), writeSubLook(l));
    keep(change.size ?? was.size, { ...was.look, ...change.look });
    if (!(await mine.save(lookPatch(change)))) keep(was.size, was.look);
  }
</script>

<Wait view={mine.view} again={() => void mine.again()}>
  {#snippet children(v)}
    {@const now = lookNow(v)}
    <div class="look">
      <div
        class="demo s-c"
        role="img"
        aria-label={t('Vorschau')}
        style={[...Object.entries(lookVars(now.look)).map(([k, x]) => `${k}: ${x}`), `--size: ${PX[now.size]}px`, `--lift: ${now.look.position === 'raised' ? RAISE_PERCENT : 0}%`].join('; ')}
      >
        <img src={picture} alt="" />
        <p><span>{t('Hörst du das auch?')}</span><br /><span>{t('Da hinten am See.')}</span></p>
      </div>
      <div class="rows">
        <Cells title={t('Aussehen')}>
          <Cell n="aa" title={t('Größe')} seg
            >{#snippet tail()}<Segs label={t('Größe')} list={sizes} value={now.size === 'xlarge' ? 'large' : now.size} change={(size) => void set({ size })}
                >{#snippet face(s)}<b style={`font-size: ${LETTER[s]}px`}>A</b>{/snippet}</Segs
              >{/snippet}</Cell
          >
          <Cell n="palette" title={t('Farbe')} seg
            >{#snippet tail()}<Segs label={t('Farbe')} list={colours} value={now.look.colour} change={(colour) => void set({ look: { colour } })}
                >{#snippet face(c)}<b style={`font-size: 15px; color: ${SUB_RGB[c]}`}>A</b>{/snippet}</Segs
              >{/snippet}</Cell
          >
          <Cell n="rect" title={t('Dunkler Hintergrund')} on={now.look.background} onclick={() => void set({ look: { background: !now.look.background } })} />
          <Cell n="alignB" title={t('Position')} seg>{#snippet tail()}<Segs label={t('Position')} list={places} value={now.look.position} change={(position) => void set({ look: { position } })} />{/snippet}</Cell>
        </Cells>
        <Cells><Cell n="reload" title={t('Zurücksetzen')} disabled={!ownLook(v)} onclick={() => void set(STANDARD)} /></Cells>
      </div>
    </div>
  {/snippet}
</Wait>

<style>
  .look,
  .rows {
    display: grid;
    gap: var(--p-28);
    align-content: start;
  }

  .demo {
    --r: var(--r-l);
    position: relative;
    width: 100%;
    aspect-ratio: 16/9;
    overflow: hidden;
  }

  .demo img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .demo p {
    position: absolute;
    inset: auto 0 calc(var(--p-16) + var(--lift));
    margin: 0;
    padding: 0 6%;
    font-size: calc(var(--size) * 0.72);
    font-weight: 500;
    line-height: 1.3;
    text-align: center;
    color: var(--sub-color);
    text-shadow: var(--sub-shadow);
    transition: bottom var(--time-select) var(--ease-spring);
  }

  .demo span {
    padding: 0.05em 0.4em;
    background: var(--sub-bg);
    -webkit-box-decoration-break: clone;
    box-decoration-break: clone;
  }

  /* In the window of the settings: over the rows, no higher than they need. */
  @media (min-width: 760px) {
    .look,
    .rows {
      gap: var(--p-22);
    }

    .demo {
      --r: var(--r-area);

      aspect-ratio: 21/9;
    }

    .demo p {
      font-size: var(--size);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .demo p {
      transition: none;
    }
  }
</style>
