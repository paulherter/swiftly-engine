<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onMount } from 'svelte';
  import { meApi, type SignIn } from '#lib/api/me';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { deviceSign } from '#lib/remote-rules';
  import { agoText } from '#lib/settings/person-line';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<SignIn[]>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => meApi.signIns());
  }
  onMount(() => void load());

  // The server stores its English fallback when a device sent no name.
  const name = (d: SignIn) => (d.name.trim() === '' || d.name === 'Unknown device' ? t('Unbekanntes Gerät') : d.name);
  async function leave(d: SignIn) {
    if (!(await ask(t('{name} abmelden?', { name: name(d) }), t('Abmelden')))) return;
    try {
      await meApi.endSignIn(d.id);
      if (view.kind === 'ready') view = { kind: 'ready', data: view.data.filter((x) => x.id !== d.id) };
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(list)}
    <Cells><Cell n="tv" title={t('Gerät verbinden')} verb={t('Code eingeben')} end="go" onclick={() => void goto(resolve('/connect'))} /></Cells>
    <Cells>
      {#each list as d (d.id)}
        <Cell n={deviceSign({ deviceName: d.name, app: d.app })} title={name(d)} sub={[d.app, d.current ? t('Dieser Browser') : agoText(d.lastSeenAt)].filter(Boolean).join(' · ')}>
          {#snippet tail()}{#if !d.current}<button type="button" class="s-b" aria-label={t('{name} abmelden', { name: name(d) })} onclick={() => void leave(d)}><Sign n="out" /></button>{/if}{/snippet}
        </Cell>
      {/each}
    </Cells>
  {/snippet}
</Wait>
