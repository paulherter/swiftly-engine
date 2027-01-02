<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type SubLocation, type SubtitlePatch, type SubtitleSettings } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { byItself } from '#lib/settings/detail-rules';
  import Form from '#lib/settings/Form.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';
  import { subError, subMessage } from '#lib/subtitles-rules';

  let view = $state<Load<SubtitleSettings>>(loading);
  let form = $state(false);
  let probe = $state<'' | 'wait' | 'ok' | 'bad'>('');
  let why = $state('');
  async function load() {
    view = loading;
    view = await settle(() => admin.subtitles());
  }
  onMount(() => void load());

  async function test() {
    probe = 'wait';
    try {
      const r = await admin.subtitlesTest();
      probe = r.ok ? 'ok' : 'bad';
      why = r.ok ? '' : subMessage(r.message);
      if (r.ok) view = { kind: 'ready', data: await admin.subtitles() };
    } catch (e) {
      probe = 'bad';
      why = subError(e);
    }
  }
  // The saved secrets never come back: an empty field keeps what is saved and is not sent.
  async function access(v: Record<string, string>) {
    const patch: SubtitlePatch = {};
    for (const k of ['apiKey', 'username', 'password'] as const) if (v[k].trim()) patch[k] = v[k].trim();
    if (!Object.keys(patch).length) return;
    try {
      view = { kind: 'ready', data: await admin.subtitlesSave(patch) };
      // The server asked OpenSubtitles before it saved.
      probe = 'ok';
    } catch (e) {
      return subError(e);
    }
  }
  async function flip(on: boolean) {
    if (!on) return void (form = true);
    if (!(await ask(t('OpenSubtitles ausschalten?'), t('Ausschalten'), { text: t('Der gespeicherte Zugang wird gelöscht. Schon geladene Untertitel bleiben.') }))) return;
    try {
      await admin.subtitlesClear();
      probe = '';
      view = { kind: 'ready', data: await admin.subtitles() };
    } catch (e) {
      toast(subError(e), 'warn');
    }
  }
  async function put(location: SubLocation) {
    if (view.kind !== 'ready') return;
    const was = view.data;
    view = { kind: 'ready', data: { ...was, location } };
    try {
      view = { kind: 'ready', data: await admin.subtitlesSave({ location }) };
    } catch (e) {
      view = { kind: 'ready', data: was };
      toast(subError(e), 'warn');
    }
  }
  const places: [SubLocation, string][] = [['media', byItself(t('Neben dem Film'))], ['data', t('Im Server-Ordner')]];
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(s)}
    <Cells title={t('OpenSubtitles')}>
      <Cell n="capO" title={t('OpenSubtitles')} on={s.configured} onclick={() => void flip(s.configured)} />
      {#if s.configured}
        <Cell n="person" title={t('Zugang')} verb={s.usernameMasked || s.apiKeyMasked ? t('Ändern') : t('Eintragen')} value={s.usernameMasked ?? s.apiKeyMasked ?? ''} end="go" onclick={() => (form = true)} />
        <Cell n="sync" title={t('Verbindung prüfen')} verb={t('Prüfen')} sub={probe === 'bad' ? why : undefined} badSub value={probe === 'wait' ? t('Wird geprüft …') : probe === 'ok' ? t('Verbunden') : undefined} disabled={probe === 'wait'} onclick={() => void test()} />
        <Cell n="down2" title={t('Heute noch übrig')} sub={s.quota.blocked && s.quota.resetsIn ? t('Es geht wieder in {time}.', { time: s.quota.resetsIn }) : undefined} value={s.quota.blocked ? '0' : s.quota.remaining === null ? '–' : String(s.quota.remaining)} badValue={s.quota.blocked} />
      {/if}
    </Cells>
    {#if s.configured}<Cells><Choice n="folder" title={t('Speichern')} list={places} value={s.location} change={(l) => void put(l)} /></Cells>{/if}
    {#if form}
      <Form
        title={t('OpenSubtitles')}
        ok={t('Speichern')}
        text={t('Den API-Schlüssel findest du auf opensubtitles.com in deinem Profil unter „API consumers“.')}
        save={access}
        close={() => (form = false)}
        fields={[
          { key: 'apiKey', label: t('API-Schlüssel'), type: 'secret', placeholder: s.apiKeyMasked ?? '', may: s.configured },
          { key: 'username', label: t('Name'), placeholder: s.usernameMasked ?? '', may: true },
          { key: 'password', label: t('Passwort'), type: 'secret', placeholder: s.hasPassword ? '••••••••' : '', may: true }
        ]}
      />
    {/if}
  {/snippet}
</Wait>
