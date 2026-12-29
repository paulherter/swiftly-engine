<script lang="ts">
  import { percent } from '../format';
  // The line to pull on: a place in a film, a volume. The knob shows while it is touched; `onset` hears every end of a pull.
  // `level`: a loudness (app: SonosHost.swift `SonosVolumeSlider`). The knob always shows, the wheel turns it, the percent stands beside it.
  type Props = { label: string; /** 0..1 */ value: number; /** what a screen reader says for a value */ say?: (v: number) => string; /** one arrow key */ step?: number; level?: boolean; /** low is at the bottom */ upright?: boolean; onset: (v: number) => void; onmove?: (v: number | null) => void };
  let { label, value, say, step = 0.05, level = false, upright = false, onset, onmove }: Props = $props();
  let held = $state<number | null>(null);
  const v = $derived(Math.max(0, Math.min(1, held ?? value)));
  function to(e: PointerEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    held = Math.max(0, Math.min(1, upright ? 1 - (e.clientY - r.top) / r.height : (e.clientX - r.left) / r.width));
    onmove?.(held);
  }
  function end(use: boolean) {
    if (held === null) return;
    if (use) onset(held);
    held = null;
    onmove?.(null);
  }
  function key(e: KeyboardEvent) {
    const next = { ArrowLeft: v - step, ArrowDown: v - step, ArrowRight: v + step, ArrowUp: v + step, Home: 0, End: 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    onset(Math.max(0, Math.min(1, next)));
  }
  function wheel(e: WheelEvent) {
    e.preventDefault();
    onset(Math.max(0, Math.min(1, v - Math.sign(e.deltaY) * step)));
  }
</script>

<div
  class="s-sl"
  class:s-lv={level}
  class:s-up={upright}
  class:s-held={held !== null}
  style={`--p: ${v}`}
  role="slider"
  tabindex="0"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={Math.round(v * 100)}
  aria-valuetext={level ? percent(Math.round(v * 100)) : say?.(v)}
  aria-orientation={upright ? 'vertical' : undefined}
  onpointerdown={(e) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    to(e);
  }}
  onpointermove={(e) => held !== null && to(e)}
  onpointerup={() => end(true)}
  onpointercancel={() => end(false)}
  onkeydown={key}
  onwheel={level ? wheel : undefined}
>
  <i></i>
</div>
{#if level}<span class="s-pc" aria-hidden="true">{percent(Math.round(v * 100))}</span>{/if}
