<script lang="ts" module>
  export type FormField = { key: string; label: string; type?: 'text' | 'password' | 'secret' | 'url' | 'email'; pin?: boolean; placeholder?: string; value?: string; /** may stay empty */ may?: boolean; autocomplete?: 'current-password' | 'new-password' | 'off'; max?: number; /** one value out of a list instead of a field */ list?: [string, string][]; /** offered while typing */ suggest?: string[] };
</script>

<script lang="ts">
  // A small form in a sheet. `save` answers with what is wrong, or nothing: then the sheet closes and `said` is told.
  import { tick, untrack } from 'svelte';
  import { t } from '../i18n';
  import Field from '../parts/Field.svelte';
  import Lab from '../parts/Lab.svelte';
  import { openMenu } from '../parts/menu';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { toast } from '../parts/toast';
  let { title, text, fields, ok, warn = false, said, save, close }: { title: string; /** a line below the fields */ text?: string; fields: FormField[]; ok: string; warn?: boolean; said?: string; save: (v: Record<string, string>) => Promise<string | void>; close: () => void } = $props();
  const uid = $props.id();
  let v = $state(untrack(() => Object.fromEntries(fields.map((f) => [f.key, f.value ?? f.list?.[0]?.[0] ?? '']))));
  let els: Record<string, HTMLInputElement | undefined> = $state({});
  let bad = $state('');
  let busy = $state(false);
  async function send(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    const empty = fields.find((f) => !f.may && !f.list && !v[f.key].trim());
    if (empty) return els[empty.key]?.focus();
    busy = true;
    bad = '';
    const wrong = await save({ ...v });
    busy = false;
    if (wrong) return void (bad = wrong);
    const line = said;
    close();
    // Only once the sheet is gone: a line inside it would leave with it.
    await tick();
    if (line) toast(line);
  }
</script>

<Sheet {title} {close}>
  <form id={uid} novalidate onsubmit={send}>
    {#each fields as f (f.key)}
      {#if f.list}
        <span class="pick"><Row kind="choice" arrow="updown" title={f.label} value={f.list.find(([x]) => x === v[f.key])?.[1]} aria-haspopup="menu" onclick={(e) => openMenu(e.currentTarget, { title: f.label, rows: (f.list ?? []).map(([x, label]) => ({ label, on: x === v[f.key], pick: () => void (v[f.key] = x) })) })} /></span>
      {:else}
        <Lab name={f.may ? `${f.label} (${t('optional')})` : f.label}><Field label={f.label} type={f.type} pin={f.pin} placeholder={f.placeholder ?? ''} autocomplete={f.autocomplete ?? 'off'} maxlength={f.max} list={f.suggest?.length ? `${uid}-${f.key}` : undefined} bind:value={v[f.key]} bind:el={els[f.key]} /></Lab>
        {#if f.suggest?.length}<datalist id="{uid}-{f.key}">{#each f.suggest as s (s)}<option value={s}></option>{/each}</datalist>{/if}
      {/if}
    {/each}
    {#if text}<p class="s-say">{text}</p>{/if}
    {#if bad}<p class="s-err" role="alert">{bad}</p>{/if}
  </form>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="submit" form={uid} class:s-warn={warn} aria-busy={busy}>{ok}</button>
  {/snippet}
</Sheet>

<style>
  .pick :global(.s-srow) {
    padding-inline: var(--p-20);
  }

  .s-err {
    padding: 0 var(--p-20) var(--p-14);
  }
</style>
