<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { admin, type NotifyPatch, type NotifyTarget } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { eventNames, webhookWhy, withEvent } from '#lib/settings/webhook-rules';
  import { dayTime } from '#lib/settings/when';
  import { settle, loading, type Load } from '#lib/state/load';

  const id = $derived(here.at?.params.id ?? '');
  let view = $state<Load<NotifyTarget>>(loading);
  let known = $state<string[]>([]);
  let editing = $state(false);
  let probe = $state<'' | 'wait' | 'ok' | 'bad'>('');
  let why = $state('');
  $effect(() => void (place.title = view.kind === 'ready' ? view.data.name : ''));
  async function load() {
    view = loading;
    view = await settle(async () => {
      const r = await admin.notifications();
      known = r.events;
      const hit = r.targets.find((x) => x.id === id);
      if (!hit) throw new Error('gone');
      return hit;
    });
  }
  onMount(() => void load());

  async function set(was: NotifyTarget, patch: Pick<NotifyPatch, 'enabled' | 'events'>) {
    view = { kind: 'ready', data: { ...was, ...patch } };
    try {
      await admin.notifyPatch(was.id, patch);
    } catch {
      // Only what was sent goes back: another switch may have been pressed since.
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, ...('events' in patch ? { events: was.events } : { enabled: was.enabled }) } };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  function flip(x: NotifyTarget, event: string) {
    const events = withEvent(x.events, event, !x.events.includes(event));
    if (!events.length) return toast(t('Wähl mindestens ein Ereignis.'), 'warn');
    void set(x, { events });
  }
  /** The saved address never comes back: an empty field keeps it. */
  async function save(x: NotifyTarget, v: Record<string, string>) {
    const url = v.url.trim() ? cleanUrl(v.url) : '';
    if (url === null) return t('Die Adresse beginnt mit http:// oder https://.');
    const patch: NotifyPatch = { ...(v.name.trim() !== x.name && { name: v.name.trim() }), ...(url && { url }) };
    if (!Object.keys(patch).length) return;
    try {
      view = { kind: 'ready', data: await admin.notifyPatch(x.id, patch) };
      probe = '';
    } catch (e) {
      return errorText(e);
    }
  }
  async function test(x: NotifyTarget) {
    probe = 'wait';
    why = '';
    try {
      const r = await admin.notifyTest(x.id);
      probe = r.ok ? 'ok' : 'bad';
      if (!r.ok) why = webhookWhy(r.message);
    } catch (e) {
      probe = 'bad';
      why = errorText(e);
    }
  }
  async function drop(x: NotifyTarget) {
    if (!(await ask(t('„{name}“ löschen?', { name: x.name }), t('Löschen')))) return;
    try {
      await admin.notifyDelete(x.id);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href('connections/webhooks'), { replace: true });
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  const last = (x: NotifyTarget) => (x.lastAt === null || x.lastOk === null ? undefined : x.lastOk ? t('Zuletzt gesendet: {when}', { when: dayTime(x.lastAt) }) : [t('Zuletzt nicht angekommen: {when}', { when: dayTime(x.lastAt) }), webhookWhy(x.lastMessage)].filter(Boolean).join(' · '));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(x)}
    <Cells>
      <Cell n="link" title={t('Eingeschaltet')} on={x.enabled} onclick={() => void set(x, { enabled: !x.enabled })} />
      <Cell n="globe" title={t('Adresse')} value={x.urlMasked.replace(/^https?:\/\/([^/]*).*$/, '$1')} end="go" onclick={() => (editing = true)} />
      <Cell
        n="playO"
        title={t('Test senden')}
        sub={probe === '' ? last(x) : why || undefined}
        badSub={probe === 'bad' || (probe === '' && x.lastOk === false)}
        value={probe === 'wait' ? t('Wird gesendet …') : probe === 'ok' ? t('Angekommen') : probe === 'bad' ? t('Nicht angekommen') : undefined}
        badValue={probe === 'bad'}
        disabled={probe === 'wait'}
        onclick={() => void test(x)}
      />
    </Cells>
    <Cells title={t('Ereignisse')}>
      {#each eventNames().filter(([e]) => known.includes(e)) as [e, name] (e)}<Cell title={name} on={x.events.includes(e)} onclick={() => flip(x, e)} />{/each}
    </Cells>
    <Cells><Cell n="trash" tone="kill" title={t('Webhook löschen')} verb={t('Löschen')} onclick={() => void drop(x)} /></Cells>
    {#if editing}<Form title={x.name} ok={t('Speichern')} fields={[{ key: 'name', label: t('Name'), value: x.name, max: 80 }, { key: 'url', label: t('Adresse'), placeholder: x.urlMasked, may: true }]} save={(v) => save(x, v)} close={() => (editing = false)} />{/if}
  {/snippet}
</Wait>
