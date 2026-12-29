<script lang="ts">
  // The settings over the page they were opened from, which stands still. A wide window: a window in the middle that opens like a menu
  // and only fades when it goes. A phone: the whole screen, up from below and down again, as the cover of the app.
  import { page } from '$app/state';
  import { calm } from '#lib/parts/motion';
  import Frame from './Frame.svelte';
  import { shut } from './go';
  import { here, inSettings } from './here.svelte';

  // Opened by address they are simply there.
  const still = inSettings(page.route.id);
  let el: HTMLElement;
  $effect(() => {
    if (!here.leaving) return;
    if (calm() && !here.wide) return here.gone();
    // The movement itself is asked, not its event: one that was cut short sends none, and the settings would stay.
    let mine = true;
    void Promise.allSettled(el.getAnimations().map((a) => a.finished)).then(() => mine && here.gone());
    return () => void (mine = false);
  });

  // The press that closes a menu closes nothing else, and the second one of a double click that opened the window is not meant for it.
  const opened = performance.now();
  let menu = false;
  function beside(e: MouseEvent) {
    if (menu || here.unsaved || e.detail > 1 || e.timeStamp - opened < 500) return; // as in parts/Sheet.svelte
    shut();
  }
</script>

{#snippet inner(n: number)}
  {@const Part = here.at?.parts[n]}
  {#if Part}<Part>{#if n + 1 < (here.at?.parts.length ?? 0)}{@render inner(n + 1)}{/if}</Part>{/if}
{/snippet}

<svelte:window onpointerdowncapture={() => (menu = !!document.querySelector('.s-menu'))} />

<div bind:this={el} class="over" class:still class:out={here.leaving} inert={here.leaving} oninput={(e) => here.typing(e)} onsubmit={() => here.sending()}>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  {#if here.wide}<div class="beside" onclick={beside}></div>{/if}
  <Frame>{@render inner(0)}</Frame>
</div>

<style>
  .over {
    position: fixed;
    z-index: 1;
    inset: 0;
    transition: transform var(--motion-sheet);
  }

  @starting-style {
    .over {
      transform: translateY(100%);
    }
  }

  .over.out {
    transform: translateY(100%);
    transition: transform var(--motion-leave);
  }

  .beside {
    position: absolute;
    inset: 0;
    background: var(--color-overlay-window);
  }

  @media (min-width: 760px) {
    .over {
      transition: opacity var(--motion-menu);
    }

    .over :global(.place) {
      transition: transform var(--motion-menu);
    }

    @starting-style {
      .over {
        opacity: 0;
        transform: none;
      }

      .over :global(.place) {
        transform: scale(.96);
      }
    }

    /* Only the light goes: a window that was still growing grows on. */
    .over.out {
      opacity: 0;
      transform: none;
      transition: opacity var(--motion-fade);
    }
  }

  .over.still:not(.out),
  .over.still :global(.place) {
    transition: none;
  }

  /* The page behind can not be scrolled; where a scroll bar takes room it keeps that room (routes/+layout.svelte). */
  :global(:root:has(.over)) {
    scrollbar-gutter: var(--bar-room, auto);
  }

  :global(:root:has(.over:not(.out))) {
    overflow: hidden;
  }

  /* The side bar behind is not beside them. */
  .over,
  :global(:root:has(.over:not(.out)) .s-toast[popover]) {
    --side-w: 0px;
  }
</style>
