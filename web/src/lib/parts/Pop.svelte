<script lang="ts">
  import { onMount, type Snippet } from 'svelte';

  // The solid surface a menu stands on: in the top layer, under its button or above it when there is no room. A press
  // beside it, Esc, a scroll of the page or a new window size close it; the arrows go through its rows.
  type Props = { anchor: HTMLElement; label: string; close: (back?: boolean) => void; children: Snippet; class?: string; /** no menu but a small list of its own */ dialog?: boolean };
  let { anchor, label, close, children, class: extra = '', dialog = false }: Props = $props();
  let el: HTMLDivElement;

  function place() {
    // The observer may speak once more after the surface is gone.
    if (!el) return;
    // In the window of the settings the field in the row is what opens it.
    const field = anchor.closest('.s-win') && anchor.querySelector('.s-pick, .s-cell > .s-g:last-child')?.getBoundingClientRect();
    const r = field || anchor.getBoundingClientRect();
    const [W, H] = [document.documentElement.clientWidth, window.innerHeight];
    const [w, h] = [el.offsetWidth, el.offsetHeight];
    // As far from the window as everything else: the margin of the page.
    const m = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--page-x')) || 16;
    const x = Math.max(m, Math.min(field ? r.right - w : anchor.matches('.s-cell, .s-srow') ? r.right - w - 8 : r.left, W - m - w));
    const below = r.bottom + 8;
    const up = below + h > H - m;
    el.style.left = `${x}px`;
    el.style.top = `${Math.max(m, up ? Math.min(H - m - h, r.top - 8 - h) : below)}px`;
    el.style.setProperty('--ox', `${r.left - x + r.width / 2}px`);
    el.style.setProperty('--oy', up ? '100%' : '0');
  }
  const items = () => [...el.querySelectorAll<HTMLElement>('button:not(:disabled), a[href]')];

  onMount(() => {
    el.showPopover();
    place();
    (el.querySelector<HTMLElement>('[aria-checked=true]') ?? items()[0] ?? el).focus({ preventScroll: true });
    // A list that arrives later makes the surface taller.
    const grown = new ResizeObserver(place);
    grown.observe(el);
    // On a sheet everything but the menu is darkened: the press that closes the menu does nothing else.
    const eat = (e: Event) => (e.preventDefault(), e.stopPropagation());
    const taste = () => document.removeEventListener('click', eat, true);
    const away = (e: Event) => {
      if (el.contains(e.target as Node) || anchor.contains(e.target as Node)) return;
      if (anchor.closest('.s-sheet')) {
        document.addEventListener('click', eat, { capture: true, once: true });
        document.addEventListener('pointerup', () => setTimeout(taste), { capture: true, once: true });
        document.addEventListener('pointerdown', taste, { capture: true, once: true });
      }
      close();
    };
    // Safari lets a page at its end tremble by a pixel and calls that a scroll: only a button that has really gone closes its menu.
    const from = anchor.getBoundingClientRect();
    const moved = (e: Event) => {
      if (el.contains(e.target as Node)) return;
      const r = anchor.getBoundingClientRect();
      if (Math.abs(r.top - from.top) > 3 || Math.abs(r.left - from.left) > 3) close();
    };
    const resized = () => close();
    document.addEventListener('pointerdown', away, true);
    // A scroll that ended just before still sends its last event in the next frame.
    const late = setTimeout(() => document.addEventListener('scroll', moved, { capture: true, passive: true }), 60);
    window.addEventListener('resize', resized);
    return () => {
      grown.disconnect();
      clearTimeout(late);
      document.removeEventListener('pointerdown', away, true);
      document.removeEventListener('scroll', moved, true);
      window.removeEventListener('resize', resized);
    };
  });

  function key(e: KeyboardEvent) {
    // Nothing typed in here reaches the page or the player behind it.
    e.stopPropagation();
    if (e.key === 'Escape') {
      e.preventDefault();
      return close(true);
    }
    const l = items();
    const i = l.indexOf(document.activeElement as HTMLElement);
    const to = { ArrowDown: i + 1, ArrowUp: i < 0 ? -1 : i - 1, Home: 0, End: -1, Tab: e.shiftKey ? i - 1 : i + 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    l[(to + l.length) % l.length]?.focus();
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_interactive_supports_focus -->
<div bind:this={el} class="s-menu s-c s-page {extra}" popover="manual" role={dialog ? 'dialog' : 'menu'} aria-label={label} tabindex="-1" onkeydown={key}>{@render children()}</div>
