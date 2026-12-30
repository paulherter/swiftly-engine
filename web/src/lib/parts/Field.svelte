<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLInputAttributes } from 'svelte/elements';
  import Sign, { type SignName } from './Sign.svelte';
  import { t } from '../i18n';

  // One line to type in. A password gets the eye. `secret`: a key of another service, hidden like a password, but no browser or
  // password manager takes it for the one of this site and fills it in. `pin`: digits in the middle, no eye. `tail`: a button at its end.
  type Props = { n?: SignName; label: string; value?: string; type?: 'text' | 'password' | 'secret' | 'search' | 'email' | 'url'; pin?: boolean; tail?: Snippet; el?: HTMLInputElement } & Omit<HTMLInputAttributes, 'type' | 'value'>;
  let { n, label, value = $bindable(''), type = 'text', pin = false, tail, el = $bindable(), placeholder, ...rest }: Props = $props();
  let shown = $state(false);
  const own = { autocomplete: 'off', autocapitalize: 'none', autocorrect: 'off', spellcheck: false, 'data-1p-ignore': '', 'data-lpignore': 'true', 'data-bwignore': '', 'data-form-type': 'other' } as const;
</script>

<label class="s-field s-c">
  {#if n}<Sign {n} />{/if}
  <input bind:this={el} type={shown || type === 'secret' ? 'text' : type} aria-label={label} placeholder={placeholder ?? label} class:s-pin={pin} class:s-secret={type === 'secret' && !shown} inputmode={pin ? 'numeric' : undefined} bind:value {...rest} {...type === 'secret' ? own : {}} />
  {#if (type === 'password' || type === 'secret') && !pin}<button type="button" aria-label={shown ? t('Passwort verbergen') : t('Passwort zeigen')} aria-pressed={shown} onclick={() => (shown = !shown)}><Sign n={shown ? 'eyeOff' : 'eye'} /></button>{/if}
  {@render tail?.()}
</label>
