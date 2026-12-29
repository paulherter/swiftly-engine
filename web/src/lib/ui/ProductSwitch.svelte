<script lang="ts">
  import { resolve } from '$app/paths';
  import { t } from '../i18n';
  import { musicFlag } from '../state/music.svelte';

  // Player | Music, the switch of the apps; only for somebody who has music. With one half there is nothing to switch.
  let { music }: { music: boolean } = $props();
</script>

{#if musicFlag.pages || music}
  <div class="s-seg s-glass" role="group" aria-label={t('Player oder Music')}>
    <i class:music></i>
    <a href={resolve('/')} aria-current={music ? undefined : 'true'}>
      <svg class="s-mk" viewBox="294 262 500 500" aria-hidden="true"><path d="M440.1,280l285,163.2c38,21.7,51.2,70,29.6,108-7,12.3-17.2,22.5-29.6,29.6l-285,163.2c-37.9,21.8-86.3,8.6-108.1-29.3-6.9-12-10.5-25.6-10.5-39.4v-326.6c0-43.7,35.5-79.2,79.2-79.2,13.8,0,27.4,3.6,39.4,10.5Z" /></svg>Player
    </a>
    <a href={resolve('/music')} aria-current={music ? 'true' : undefined}>
      <svg class="s-mk" viewBox="262 262 500 500" aria-hidden="true"><rect x="271.36" y="424.96" width="128" height="174.08" rx="64" /><rect x="448" y="266.24" width="128" height="491.52" rx="64" /><rect x="624.64" y="353.28" width="128" height="317.44" rx="64" /></svg>Music
    </a>
  </div>
{/if}

<style>
  i {
    transition: transform var(--time-select) var(--ease-spring);
  }

  i.music {
    transform: translateX(100%);
  }
</style>
