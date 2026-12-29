<script lang="ts">
  import { hourText } from '#lib/format';
  // Live TV has no timeline to grab (app: PlayerBar.swift, live): when the programme began, how far it is, when it ends.
  let { from, to, now }: { /** Unix ms */ from: number; to: number; now: number } = $props();
  const share = $derived(to > from ? Math.min(1, Math.max(0, (now - from) / (to - from))) : 0);
</script>

<div class="live num">
  <span class="begun">{hourText(from)}</span>
  <span class="gauge"><i style="transform: scaleX({share})"></i></span>
  <span class="ends">{hourText(to)}</span>
</div>

<style>
  .live {
    display: flex;
    align-items: center;
    gap: var(--player-time-gap);
    height: var(--player-time-row);
    font-size: var(--player-time-type);
    font-weight: 600;
  }
  .gauge {
    flex: 1;
    height: var(--player-track);
    border-radius: var(--radius-pill);
    background: var(--player-rail);
    overflow: hidden;
  }
  .gauge i {
    display: block;
    height: 100%;
    background: var(--color-accent-base);
    transform-origin: left center;
  }
  .begun {
    width: var(--player-time-left);
  }
  .ends {
    min-width: var(--player-time-right);
    text-align: right;
  }
  @media (max-width: 700px), (max-height: 500px) {
    .begun {
      width: auto;
      min-width: var(--player-time-left-phone);
    }
    .ends {
      min-width: var(--player-time-right-phone);
    }
  }
</style>
