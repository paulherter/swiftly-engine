<script lang="ts">
  import Sheet from '../parts/Sheet.svelte';
  import Lab from '../parts/Lab.svelte';
  import Field from '../parts/Field.svelte';
  import { ApiError } from '../api/client';
  import { t } from '../i18n';

  // One name field in a sheet: create a playlist, rename one. `save` throws to show a problem and keep the sheet open.
  let { title, initial = '', action, save, close }: { title: string; initial?: string; action: string; save: (name: string) => Promise<void>; close: () => void } = $props();
  const uid = $props.id();
  let name = $state((() => initial)());
  let busy = $state(false);
  let problem = $state('');
  let field: HTMLInputElement | undefined = $state();

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    const n = name.trim();
    if (busy) return;
    if (!n) return field?.focus();
    busy = true;
    problem = '';
    try {
      await save(n);
      close();
    } catch (err) {
      busy = false;
      problem = err instanceof ApiError && err.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das hat nicht geklappt. Versuch es noch mal.');
    }
  }
</script>

<Sheet {title} {close}>
  <form id="{uid}-f" onsubmit={submit}>
    <Lab name={t('Name')}><Field label={t('Name')} maxlength={120} autocomplete="off" bind:el={field} bind:value={name} /></Lab>
    {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  </form>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="submit" form="{uid}-f" aria-busy={busy} disabled={busy}>{action}</button>
  {/snippet}
</Sheet>
