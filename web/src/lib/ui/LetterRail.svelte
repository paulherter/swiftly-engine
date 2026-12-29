<script lang="ts">
  import { condense, entryAt, ROW_DESKTOP, SLOT_TOUCH } from '../alphabet-rail';
  import { t } from '../i18n';

  // The Player's AlphabetRail (swiftly-desktop/library_screen.rs rail_node): 22 wide, letters 11/600 in the accent colour.
  // Rows are 22 high, less when the box is short, and the strip sits centred in its box. Dragging along it scrubs.
  let { letters, lit, onjump }: { letters: string[]; lit: string | undefined; onjump: (letter: string, scrub: boolean) => void } = $props();
  let box: HTMLElement | undefined = $state();
  let height = $state(0);
  let touch = $state(false);
  let down = false;
  let last = '';

  $effect(() => {
    const q = matchMedia('(max-width: 759px)');
    const set = () => (touch = q.matches);
    set();
    q.addEventListener('change', set);
    return () => q.removeEventListener('change', set);
  });

  const shown = $derived(condense(letters, height / (touch ? SLOT_TOUCH : ROW_DESKTOP)));
  const row = $derived(Math.min(22, height / Math.max(1, shown.length)));
  const strip = $derived(row * shown.length);

  /** It stands in the window, so it hangs beside the page that settles: inside, it would move with it. */
  function beside(el: HTMLElement) {
    el.closest('.stand')?.after(el);
    return { destroy: () => el.remove() };
  }

  function at(e: PointerEvent): string | undefined {
    if (!box) return undefined;
    const r = box.getBoundingClientRect();
    const top = (height - strip) / 2;
    return shown[entryAt(e.clientY - r.top - top, strip, shown.length)];
  }
  function go(e: PointerEvent, scrub: boolean) {
    const l = at(e);
    if (l === undefined || l === last) return;
    last = l;
    onjump(l, scrub);
  }
</script>

<!-- the buttons inside are the keyboard way; the pointer on the strip is the scrub -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div
  class="rail"
  role="group"
  aria-label={t('A bis Z')}
  use:beside
  bind:this={box}
  bind:clientHeight={height}
  onpointerdown={(e) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    down = true;
    last = '';
    box?.setPointerCapture(e.pointerId);
    go(e, false);
  }}
  onpointermove={(e) => down && go(e, true)}
  onpointerup={() => (down = false)}
  onpointercancel={() => (down = false)}
>
  <div class="strip" style="height: {strip}px; top: {(height - strip) / 2}px">
    {#each shown as l (l)}
      <button class="l" style="height: {row}px" tabindex="-1" aria-label={l} aria-current={l === lit || undefined} onclick={(e) => e.detail === 0 && onjump(l, false)}>{l}</button>
    {/each}
  </div>
</div>

<style>
  /* The box: under the title and the filters, above the bar at the foot. */
  .rail {
    position: fixed;
    z-index: 5;
    top: calc(var(--p-114) + env(safe-area-inset-top));
    bottom: calc(var(--p-130) + env(safe-area-inset-bottom));
    right: var(--p-2);
    width: 22px;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
    cursor: pointer;
  }

  /* hit slop: the finger may land 8 left of the letters */
  .rail::before {
    content: '';
    position: absolute;
    inset: 0 0 0 -8px;
  }

  .strip {
    position: absolute;
    left: 0;
    width: 22px;
    display: flex;
    flex-direction: column;
  }

  .l {
    display: block;
    width: 22px;
    padding: 0;
    font-size: 11px;
    font-weight: 600;
    line-height: 1;
    text-align: center;
    color: var(--color-accent-base);
  }
</style>
