<script lang="ts">
  import Sign from '../../parts/Sign.svelte';
  import { toast } from '../../parts/toast';
  import { music } from '../../state/music-player.svelte';
  import { cast } from '../../cast/session.svelte';
  import { castButtonShown } from '../../cast/rules';
  import { castProblemText } from '../../cast/problem';
  import { t } from '../../i18n';

  // The cast button of the music player: no cast support = no button. Casting shows the device beside it (`full`).
  let { full = false }: { full?: boolean } = $props();
  const casting = $derived(music.castOn && cast.state.kind === 'casting');
  const device = $derived(cast.state.kind === 'casting' ? cast.state.device : '');
  const connecting = $derived(cast.state.kind === 'connecting');
  $effect(() => {
    void cast.init();
  });

  async function click() {
    if (casting) return cast.disconnect();
    const p = await music.castStart();
    if (p) {
      void toast(castProblemText(p), 'warn');
      cast.dismiss();
    }
  }
</script>

{#if cast.pending && music.now}<span class="s-b" aria-hidden="true"></span>{/if}
{#if castButtonShown(cast.state) && music.now}
  <button type="button" class="s-b s-dev" class:s-on={casting} aria-pressed={casting} aria-busy={connecting} disabled={connecting} aria-label={casting ? t('Übertragung beenden') : t('Auf ein Gerät übertragen')} onclick={() => void click()}>
    <Sign n="cast" />{#if full || casting}<span role="status">{casting ? device : ''}</span>{/if}
  </button>
{/if}
