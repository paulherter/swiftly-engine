<script lang="ts">
  // The large player of what runs on another device (phone): poster, buttons, line and "Hier weiterschauen".
  import { onMount, type Snippet } from 'svelte';
  import { imageUrl, type Marked } from '../api/client';
  import { t } from '../i18n';
  import Btn from '../parts/Btn.svelte';
  import Round from '../parts/Round.svelte';
  import Sign, { type SignName } from '../parts/Sign.svelte';
  import Art from './Art.svelte';

  type Props = { name: string; device: string; sign: SignName; art: { id: string; of: Marked; wide: boolean; tall: boolean } | null; moves: Snippet; time: Snippet; here: () => void; close: () => void };
  let { name, device, sign, art, moves, time, here, close }: Props = $props();
  let dlg: HTMLDialogElement;
  let out = $state(false);
  let mounted = true;
  onMount(() => {
    dlg.showModal();
    return () => {
      mounted = false;
      dlg.close();
    };
  });
  // It leaves downwards before the dialog closes.
  function leave() {
    if (out) return;
    out = true;
    setTimeout(() => dlg?.close(), matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 220);
  }
</script>

<dialog
  bind:this={dlg}
  class="s-remote"
  class:s-out={out}
  aria-label={name}
  onclose={() => mounted && close()}
  oncancel={(e) => {
    e.preventDefault();
    leave();
  }}
>
  {#if art}<div class="s-back" style:background-image="url('{imageUrl(art.id, art.wide ? 'backdrop' : 'primary', 480, art.of)}')"></div>{/if}
  <div class="s-dim"></div>
  <header>
    <div>
      <h3>{name}</h3>
      <div class="s-on"><Sign n={sign} />{t('Läuft auf „{name}“', { name: device })}</div>
    </div>
    <Round n="close" label={t('Player schließen')} onclick={leave} />
  </header>
  <div class="s-col">
    <span class="s-pic s-c">{#if art}<Art id={art.id} kind="primary" has={art.tall} width={640} of={art.of} symbol="film" eager />{/if}</span>
    {@render moves()}
    <div class="s-foot">{@render time()}<Btn n="phone" onclick={here}>{t('Hier weiterschauen')}</Btn></div>
  </div>
</dialog>
