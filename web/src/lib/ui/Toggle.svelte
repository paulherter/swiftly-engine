<script lang="ts">
  // The bare switch of a row that is no button itself.
  let { on, label, change, disabled = false }: { on: boolean; label: string; change: (next: boolean) => void; disabled?: boolean } = $props();
</script>

<button type="button" class="toggle" role="switch" aria-checked={on} aria-label={label} {disabled} onclick={() => change(!on)}><span class="s-sw"><i></i></span></button>

<style>
  .toggle {
    flex: none;
  }

  .toggle:disabled {
    opacity: 0.5;
  }
</style>
