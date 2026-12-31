<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { errorText } from '#lib/api/error-text';
  import { pluginsApi, type Plugin, type PluginCheck, type PluginSetting, type PluginSource } from '#lib/api/plugins';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import { about, fieldName, hears, may, offerFor, reaches, sourcePlace, shownValue, stopWhy, typed } from '#lib/settings/plugin-rules';
  import PluginSheet from '#lib/settings/PluginSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { dayTime } from '#lib/settings/when';
  import { settle, loading, type Load } from '#lib/state/load';

  const id = $derived(here.at?.params.id ?? '');
  let view = $state<Load<Plugin>>(loading);
  let editing = $state<PluginSetting | null>(null);
  let check = $state<PluginCheck | null>(null);
  let looking = $state(false);
  let sources = $state<PluginSource[]>([]);
  const offer = $derived(view.kind === 'ready' ? offerFor(view.data, sources) : undefined);
  const from = $derived.by(() => {
    if (view.kind !== 'ready') return '';
    const { id: at, name } = view.data.source;
    const s = sources.find((x) => x.id === at);
    return s && at !== 'development' ? sourcePlace(s.address) : name;
  });
  const show = (data: Plugin) => (view = { kind: 'ready', data });
  $effect(() => void (place.title = view.kind === 'ready' ? view.data.name : ''));
  async function load() {
    view = loading;
    view = await settle(async () => {
      const hit = (await pluginsApi.list()).find((x) => x.id === id);
      if (!hit) throw new Error('gone');
      return hit;
    });
    if (view.kind === 'ready') sources = await pluginsApi.catalog().catch(() => []);
  }
  onMount(() => void load());

  async function change(was: Plugin, now: Plugin, patch: Parameters<typeof pluginsApi.patch>[1]) {
    show(now);
    try {
      show(await pluginsApi.patch(was.id, patch));
    } catch (e) {
      show(was);
      toast(errorText(e), 'warn');
    }
  }
  const flip = (x: Plugin) => change(x, { ...x, enabled: !x.enabled }, { enabled: !x.enabled });
  const turn = (x: Plugin, s: PluginSetting) => change(x, { ...x, settings: x.settings.map((o) => (o === s ? { ...s, value: s.value !== true } : o)) }, { settings: { [s.key]: s.value !== true } });
  /** An address or a key never comes back: an empty field keeps it, unless it may be empty and there is one to take away. */
  async function save(x: Plugin, s: PluginSetting, v: Record<string, string>) {
    let value = typed(s, v.value);
    if (value === undefined) return t('Das ist keine Zahl.');
    if (s.kind === 'url' && typeof value === 'string') value = cleanUrl(value);
    if (s.kind === 'url' && v.value.trim() && !value) return t('Die Adresse beginnt mit http:// oder https://.');
    if (value === null && s.required) return;
    try {
      show(await pluginsApi.patch(x.id, { settings: { [s.key]: value } }));
    } catch (e) {
      return errorText(e);
    }
  }
  async function look(x: Plugin) {
    looking = true;
    try {
      check = await pluginsApi.check(x.source.id, x.id);
    } catch (e) {
      toast(errorText(e), 'warn');
    }
    looking = false;
  }
  async function drop(x: Plugin) {
    if (!(await ask(t('„{name}“ entfernen?', { name: x.name }), t('Entfernen'), { text: t('Seine Einstellungen gehen mit.') }))) return;
    try {
      await pluginsApi.remove(x.id);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href('connections/plugins'), { replace: true });
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(x)}
    <Cells>
      <Cell n="box" title={t('Eingeschaltet')} sub={stopWhy(x.stopped) || (x.incomplete ? t('Einstellungen fehlen') : x.lastAt && x.lastOk === false ? t('Zuletzt fehlgeschlagen: {when}', { when: dayTime(x.lastAt) }) : undefined)} badSub={x.stopped !== null || x.lastOk === false} on={x.enabled} disabled={x.incomplete && !x.enabled} onclick={() => void flip(x)} />
    </Cells>
    {#if x.settings.length}
      <Cells title={t('Einstellungen')}>
        {#each x.settings as s (s.key)}
          {#if s.kind === 'switch'}<Cell title={fieldName(s)} on={s.value === true} onclick={() => void turn(x, s)} />
          {:else}<Cell title={fieldName(s)} value={shownValue(s) || t('Leer|Feld')} end="go" onclick={() => (editing = s)} />{/if}
        {/each}
      </Cells>
    {/if}
    <Cells title={t('Rechte')}>
      <Cell title={t('Was es tut')} sub={about(x)} />
      <Cell title={t('Erfährt von')} sub={hears(x)} />
      <Cell title={t('Verbindet sich mit')} sub={reaches(x)} />
      <Cell title={t('Darf')} sub={may(x)} />
    </Cells>
    {#if x.dropped}<Cells><Cell title={t('Ausgelassene Ereignisse')} sub={t('Es kamen mehr, als das Plugin schafft.')} badSub value={String(x.dropped)} /></Cells>{/if}
    {#if x.log.length}
      <Cells title={t('Protokoll')}>
        {#each x.log.slice(0, 20) as l, i (i)}<Cell title={l.text} sub={dayTime(l.at)} badSub={l.level === 'error'} />{/each}
      </Cells>
    {/if}
    <Cells>
      <Cell title={t('Autor')} value={x.author} />
      <Cell title={t('Version')} value={x.version} />
      <Cell title={t('Quelle')} value={from} />
      {#if offer?.state === 'update'}<Cell n="reload" title={t('Update auf {version}', { version: offer.version })} verb={t('Aktualisieren|Plugin')} disabled={looking} onclick={() => void look(x)} />
      {:else if offer?.state === 'installed' && x.stopped === 'file'}<Cell n="reload" title={t('Noch mal installieren')} disabled={looking} onclick={() => void look(x)} />{/if}
      <Cell n="trash" tone="kill" title={t('Plugin entfernen')} verb={t('Entfernen')} onclick={() => void drop(x)} />
    </Cells>
    {#if editing}{@const s = editing}<Form title={fieldName(s)} ok={t('Speichern')} fields={[{ key: 'value', label: fieldName(s), type: s.kind === 'url' ? 'url' : s.kind === 'secret' ? 'secret' : 'text', value: s.kind === 'url' || s.kind === 'secret' ? '' : shownValue(s), placeholder: s.kind === 'url' ? (s.shown ?? 'https://') : '', may: !s.required, max: 2000 }]} save={(v) => save(x, s, v)} close={() => (editing = null)} />{/if}
  {/snippet}
</Wait>
{#if check && view.kind === 'ready'}<PluginSheet {check} source={from} done={(p) => { show(p); void pluginsApi.catalog().then((s) => (sources = s), () => {}); }} close={() => (check = null)} />{/if}
