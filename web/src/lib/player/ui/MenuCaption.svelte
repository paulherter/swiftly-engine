<script lang="ts">
  // The small heading over a list of a player menu ("TON").
  let { text }: { text: string } = $props();
</script>

<h3>{text}</h3>

<style>
  h3 {
    flex: none;
    margin: 0 0 var(--space-snug);
    padding: 0 var(--player-menu-pad);
    font-size: var(--player-menu-small);
    line-height: var(--space-4);
    font-weight: 600;
    letter-spacing: 0.02em;
    text-transform: uppercase;
    color: var(--player-text-caption);
  }
</style>
