<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { onMount } from 'svelte';
  import { errorText } from '#lib/api/error-text';
  import { pluginsApi, type Plugin, type PluginCheck, type PluginOffer, type PluginSource } from '#lib/api/plugins';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { about, sourcePlace, stateWhy } from '#lib/settings/plugin-rules';
  import PluginSheet from '#lib/settings/PluginSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<PluginSource[]>>(loading);
  let adding = $state(false);
  let busy = $state('');
  let check = $state<{ source: string; is: PluginCheck } | null>(null);
  async function load() {
    view = loading;
    view = await settle(() => pluginsApi.catalog());
  }
  onMount(() => void load());

  async function look(s: PluginSource, x: PluginOffer) {
    if (busy) return;
    busy = `${s.id} ${x.id}`;
    try {
      check = { source: s.id === 'development' ? s.name : sourcePlace(s.address), is: await pluginsApi.check(s.id, x.id) };
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    busy = '';
  }
  async function add(v: Record<string, string>) {
    try {
      await pluginsApi.addSource(v.address.trim());
    } catch (e) {
      return errorText(e);
    }
    void load();
  }
  async function drop(s: PluginSource) {
    if (!(await ask(t('„{name}“ entfernen?', { name: s.name }), t('Entfernen'), { text: t('Installierte Plugins bleiben, bekommen aber keine Updates mehr.') }))) return;
    try {
      await pluginsApi.removeSource(s.id);
      void load();
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  // Straight on to its settings and the switch.
  // eslint-disable-next-line svelte/no-navigation-without-resolve
  const there = (p: Plugin) => void goto(href(`connections/plugins/${p.id}`), { replace: true });
  const free = (x: PluginOffer) => x.state === 'new' || x.state === 'update';
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(sources)}
    {#each sources as s (s.id)}
      <Cells title={`${s.name} · ${s.id === 'development' ? s.address : sourcePlace(s.address)}`}>
        {#each s.plugins as x, i (i)}
          {#if free(x)}<Cell n="box" title={x.name} sub={about(x)} verb={x.state === 'new' ? t('Installieren') : t('Aktualisieren|Plugin')} disabled={busy !== ''} aria-busy={busy === `${s.id} ${x.id}`} onclick={() => void look(s, x)} />
          {:else}<Cell n="box" title={x.name} sub={stateWhy(x.state) || about(x)} badSub={x.state !== 'installed'} value={x.state === 'installed' ? t('Installiert') : ''} />{/if}
        {:else}<Cell tone="nix" title={s.error === null ? t('Keine Plugins') : s.error === 'plugin_unreachable' ? t('Die Quelle antwortet nicht.') : t('Unter dieser Adresse gibt es keine Plugin-Liste.')} />{/each}
      </Cells>
    {/each}
    <Cells title={t('Quellen')}>
      {#each sources as s (s.id)}
        {#if s.id === 'development'}<Cell n="folder" title={s.name} sub={s.address} />
        {:else}<Cell n="link" title={s.name} sub={sourcePlace(s.address)} verb={t('Entfernen')} onclick={() => void drop(s)} />{/if}
      {/each}
      <Cell n="plus" tone="add" title={t('Quelle hinzufügen')} onclick={() => (adding = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if adding}<Form title={t('Quelle hinzufügen')} ok={t('Hinzufügen')} fields={[{ key: 'address', label: t('Adresse'), type: 'url', placeholder: 'https://github.com/…' }]} save={add} close={() => (adding = false)} />{/if}
{#if check}<PluginSheet check={check.is} source={check.source} done={there} close={() => (check = null)} />{/if}
