<script lang="ts">
  import { clock } from '../logic';
  import { chapterAt, trackPieces, type Chapter } from '../chapters';
  import { t } from '#lib/i18n';
  import { engineUrl } from '#lib/api/client';
  import type { PlanTrickplay } from '#lib/api/types';
  import { clampTip, sheetPath, tileAt, usable } from '../trickplay';

  // The timeline (app: PlayerControls.swift `SwiftlyPlayerScrubber`, the touch form the Mac app runs): a 4 pt line without a handle,
  // one piece per chapter; while it is held the piece under the place grows to 8 and the preview stands above it. A drag moves
  // from where the film is, a click jumps to the pointer.
  let { time, duration, buffered, chapters = [], trickplay, trickFrom = 0, trickTo = Infinity, onseek, onscrub }: {
    /** ms */
    time: number;
    /** s */
    duration: number;
    /** s */
    buffered: number;
    chapters?: Chapter[];
    /** The preview sheets of the file; none (or sheets that fail to load) = only the label shows. */
    trickplay?: PlanTrickplay;
    /** The stretch of the bar (s) the sheets belong to: the running file of a film in parts. */
    trickFrom?: number;
    trickTo?: number;
    onseek: (seconds: number, final: boolean) => void;
    onscrub: (on: boolean) => void;
  } = $props();

  // A hand moves this far (px) before a click becomes a drag; a chapter start catches the drag this close.
  const DRAG_FROM = 4;
  const SNAP = 5;

  let bar: HTMLElement | undefined = $state();
  let width = $state(0);
  let held = $state(false);
  let hand: { x: number; share: number; moved: boolean } | null = null;
  let last = 0;

  const share = $derived(duration > 0 ? Math.min(1, time / (duration * 1000)) : 0);
  const loaded = $derived(duration > 0 ? Math.min(1, buffered / duration) : 0);
  const pieces = $derived(trackPieces(chapters, duration, width));
  const part = (from: number, to: number, at: number) => Math.min(1, Math.max(0, (at - from) / (to - from)));

  function pull(x: number): number {
    const raw = Math.min(1, Math.max(0, hand!.share + (x - hand!.x) / width));
    const mark = pieces.slice(1).find((p) => Math.abs(p.from - raw) * width <= SNAP);
    return mark ? mark.from : raw;
  }

  // The preview: the tile of the time, cut from its sheet. A sheet that fails hides the picture for good.
  const PREVIEW_W = 160;
  let broken = $state(false);
  let lastTp: PlanTrickplay | undefined;
  $effect(() => {
    if (trickplay !== lastTp) {
      lastTp = trickplay;
      broken = false;
    }
  });
  const spot = $derived(time / 1000);
  const tile = $derived(!broken && usable(trickplay) && held && duration > 0 && spot >= trickFrom && spot < trickTo ? tileAt(trickplay, (spot - trickFrom) * 1000) : null);
  const k = $derived(trickplay ? PREVIEW_W / trickplay.width : 1);
  const previewH = $derived(trickplay ? Math.round(trickplay.height * k) : 0);
  const sheetUrl = (n: number) => (trickplay ? engineUrl(sheetPath(trickplay, n)) : '');
  const tipX = $derived(clampTip(share * width, tile ? PREVIEW_W : 72, width));
  const chapterName = $derived(duration > 0 ? (chapters[chapterAt(spot, chapters)]?.name ?? '') : '');
</script>

<div
  class="bar"
  bind:this={bar}
  bind:clientWidth={width}
  role="slider"
  tabindex="0"
  aria-label={t('Position')}
  aria-valuemin="0"
  aria-valuemax={Math.round(duration)}
  aria-valuenow={Math.round(time / 1000)}
  aria-valuetext={clock(time)}
  onpointerdown={(e) => {
    if (!(duration > 0)) return;
    held = true;
    hand = { x: e.clientX, share, moved: false };
    onscrub(true);
    bar?.setPointerCapture(e.pointerId);
  }}
  onpointermove={(e) => {
    if (!hand) return;
    if (!hand.moved && Math.abs(e.clientX - hand.x) < DRAG_FROM) return;
    hand.moved = true;
    last = pull(e.clientX);
    onseek(last * duration, false);
  }}
  onpointerup={(e) => {
    if (!hand) return;
    const r = bar!.getBoundingClientRect();
    const to = hand.moved ? last : Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    held = false;
    hand = null;
    onscrub(false);
    onseek(to * duration, true);
  }}
  onpointercancel={() => {
    held = false;
    hand = null;
    onscrub(false);
  }}
>
  {#each pieces as p (p.from)}
    <span class="piece" class:on={held && share >= p.from && (share < p.to || p.to === 1)} style="left: calc({p.from * 100}% + {p.from > 0 ? 1 : 0}px); right: calc({(1 - p.to) * 100}% + {p.to < 1 ? 1 : 0}px)">
      <i class="buf" style="transform: scaleX({part(p.from, p.to, loaded)})"></i>
      <i class="fill" style="transform: scaleX({part(p.from, p.to, share)})"></i>
    </span>
  {/each}
  {#if held}
    <span class="tip" style="transform: translateX({tipX}px) translateX(-50%)">
      {#if tile && trickplay}
        <span class="preview" style="width: {PREVIEW_W}px; height: {previewH}px; background-image: url('{sheetUrl(tile.sheet)}'); background-size: {trickplay.width * trickplay.tileWidth * k}px {trickplay.height * trickplay.tileHeight * k}px; background-position: -{tile.x * k}px -{tile.y * k}px"></span>
        <img class="probe" src={sheetUrl(tile.sheet)} alt="" onerror={() => (broken = true)} />
      {/if}
      <span class="label num">{#if chapterName}<span class="chapter">{chapterName}</span>{/if}{clock(time)}</span>
    </span>
  {/if}
</div>

<style>
  .bar {
    position: relative;
    flex: 1;
    min-width: 0;
    height: var(--player-time-row);
    cursor: pointer;
    touch-action: none;
  }
  /* The hand finds the line from above too. */
  .bar::before {
    content: '';
    position: absolute;
    inset: calc(-1 * var(--player-time-reach)) 0 0;
  }
  .piece {
    position: absolute;
    top: calc(50% - var(--player-track) / 2);
    height: var(--player-track);
    border-radius: var(--radius-pill);
    background: var(--player-rail);
    overflow: hidden;
    transition: transform var(--player-motion-held);
    pointer-events: none;
  }
  .piece.on {
    transform: scaleY(2);
  }
  .piece i {
    position: absolute;
    inset: 0;
    transform-origin: left center;
  }
  .buf {
    background: var(--player-rail-loaded);
    opacity: 0.4;
  }
  .fill {
    background: var(--color-text-on-glass);
  }
  .tip {
    position: absolute;
    left: 0;
    bottom: calc(50% + var(--space-3));
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--player-label-gap);
    pointer-events: none;
    white-space: nowrap;
  }
  .preview {
    display: block;
    border-radius: var(--radius-control);
    outline: 1px solid var(--player-preview-edge);
    outline-offset: -1px;
    background-repeat: no-repeat;
    background-color: var(--color-surface-base);
  }
  .probe {
    display: none;
  }
  .label {
    padding: var(--player-label-pad) var(--space-2);
    border-radius: var(--radius-pill);
    background: var(--player-label);
    font-size: var(--player-time-type);
    line-height: 1.25;
    font-weight: 600;
  }
  .chapter {
    margin-right: var(--space-2);
  }
  .bar:focus-visible {
    outline: none;
  }
  .bar:focus-visible .piece {
    outline: 2px solid var(--color-accent-base);
    outline-offset: 2px;
  }
</style>
