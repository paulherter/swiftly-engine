<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLInputAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';
  import { t } from '../i18n';

  // One line to type in. A password gets the eye. `pin`: digits in the middle, no eye. `tail`: a button at its end.
  type Props = { n?: SignName; label: string; value?: string; type?: 'text' | 'password' | 'search' | 'email' | 'url'; pin?: boolean; tail?: Snippet; el?: HTMLInputElement } & Omit<HTMLInputAttributes, 'type' | 'value'>;
  let { n, label, value = $bindable(''), type = 'text', pin = false, tail, el = $bindable(), placeholder, ...rest }: Props = $props();
  let shown = $state(false);
</script>

<label class="s-field s-c">
  {#if n}<Sign {n} />{/if}
  <input bind:this={el} type={shown ? 'text' : type} aria-label={label} placeholder={placeholder ?? label} class:s-pin={pin} inputmode={pin ? 'numeric' : undefined} bind:value {...rest} />
  {#if type === 'password' && !pin}<button type="button" aria-label={shown ? t('Passwort verbergen') : t('Passwort zeigen')} aria-pressed={shown} onclick={() => (shown = !shown)}><Sign n={shown ? 'eyeOff' : 'eye'} /></button>{/if}
  {@render tail?.()}
</label>
