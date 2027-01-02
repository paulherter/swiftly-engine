<script lang="ts">
  import { requestsApi } from '#lib/api/requests';
  import { meApi, type UiLanguage } from '#lib/api/me';
  import { savedLang, t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { toast } from '#lib/parts/toast';
  import { avatarProblem, passwordError, passwordProblem, passwordText, pinError, pinProblem, pinText, UI_LANGUAGES } from '#lib/settings-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { language } from '#lib/settings/language';
  import { mine } from '#lib/settings/mine.svelte';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { session } from '#lib/state/session.svelte';

  let form = $state<'password' | 'pin' | 'nopin' | null>(null);

  // The picture
  let file: HTMLInputElement;
  async function pick(e: Event & { currentTarget: HTMLInputElement }) {
    const f = e.currentTarget.files?.[0];
    e.currentTarget.value = '';
    if (!f) return;
    const bad = avatarProblem(f);
    if (bad) return toast(bad, 'warn');
    await picture(() => meApi.setAvatar(f), t('Profilbild gespeichert'), true);
  }
  async function picture(run: () => Promise<void>, said: string, has: boolean) {
    try {
      await run();
      session.hasAvatar = has;
      session.avatarRev += 1;
      await mine.load();
      toast(said);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const face = (b: HTMLElement) =>
    openMenu(b, {
      title: t('Profilbild'),
      rows: [
        { n: 'image', label: t('Bild wählen'), pick: () => file.click() },
        ...(mine.data?.hasAvatar ? [{ n: 'trash' as const, label: t('Entfernen'), warn: true, pick: () => void picture(meApi.removeAvatar, t('Profilbild entfernt'), false) }] : [])
      ]
    });

  async function password(v: Record<string, string>) {
    const bad = passwordProblem(v.old, v.next, v.rep);
    if (bad) return passwordText(bad);
    try {
      await meApi.changePassword(v.old, v.next);
    } catch (e) {
      return passwordError(e);
    }
  }
  async function pin(v: Record<string, string>) {
    const bad = pinProblem(v.pin, v.rep);
    return bad ? pinText(bad) : keepPin(v.pin, v.password);
  }
  async function keepPin(next: string | null, pass: string) {
    try {
      await meApi.setPin(next, pass);
      await mine.load();
    } catch (e) {
      return pinError(e);
    }
  }
  const pins = (b: HTMLElement) =>
    mine.data?.hasPin
      ? openMenu(b, {
          title: t('PIN'),
          rows: [
            { n: 'pencil', label: t('Ändern'), pick: () => (form = 'pin') },
            { n: 'trash', label: t('Entfernen'), warn: true, pick: () => (form = 'nopin') }
          ]
        })
      : void (form = 'pin');

  async function leave() {
    if (await ask(t('Abmelden?'), t('Abmelden'))) await session.signOut();
  }

  // Only where the administrator switched it on: what lands on the watchlist and is not here is requested.
  let auto = $state<{ available: boolean; enabled: boolean } | null>(null);
  $effect(() => {
    if (features.on('wish-overrides')) requestsApi.autoRequest().then((r) => (auto = r), () => (auto = null));
  });
  async function flip() {
    if (!auto) return;
    const was = auto;
    auto = { ...was, enabled: !was.enabled };
    try {
      auto = await requestsApi.setAutoRequest(auto.enabled);
    } catch {
      auto = was;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait view={mine.view} again={() => void mine.again()}>
  {#snippet children(v)}
    <Cells title={t('Anmeldung')}>
      <Cell n="image" title={t('Profilbild')} verb={t('Ändern')} end="menu" onclick={(e) => face(e.currentTarget)} />
      <Cell n="lock" title={t('Passwort ändern')} verb={t('Ändern')} end="go" onclick={() => (form = 'password')} />
      <Cell n="qr" title={t('PIN')} value={v.hasPin ? t('Ein') : t('Aus')} end="menu" onclick={(e) => pins(e.currentTarget)} />
      <Cell n="laptop" title={t('Geräte')} end="go" href={href('account/devices')} />
    </Cells>
    <Cells>
      <Choice n="globe" title={t('Sprache')} list={UI_LANGUAGES.map((l) => [l.id, t(l.label)])} value={(savedLang() ?? 'auto') as UiLanguage} change={(l) => void language(l)} />
      {#if features.on('scrobbling')}<Cell n="link" title={t('Verknüpfungen')} end="go" href={href('account/links')} />{/if}
    </Cells>
    {#if auto?.available}
      <Cells title={t('Anfragen')}><Cell n="bookmarkO" title={t('Von der Merkliste anfragen')} on={auto.enabled} onclick={() => void flip()} /></Cells>
    {/if}
    <Cells>
      <Cell n="out" title={t('Abmelden')} end="go" onclick={() => void leave()} />
    </Cells>
  {/snippet}
</Wait>
<input bind:this={file} type="file" hidden accept="image/jpeg,image/png,image/webp" onchange={pick} />

{#if form === 'password'}
  <Form
    title={t('Passwort ändern')}
    ok={t('Speichern')}
    said={t('Passwort geändert')}
    save={password}
    close={() => (form = null)}
    fields={[
      { key: 'old', label: t('Aktuelles Passwort'), type: 'password', autocomplete: 'current-password' },
      { key: 'next', label: t('Neues Passwort'), type: 'password', autocomplete: 'new-password', placeholder: t('Mindestens 8 Zeichen') },
      { key: 'rep', label: t('Neues Passwort wiederholen'), type: 'password', autocomplete: 'new-password' }
    ]}
  />
{:else if form === 'pin'}
  <Form
    title={mine.data?.hasPin ? t('PIN ändern') : t('PIN einrichten')}
    ok={t('Speichern')}
    said={t('PIN gespeichert')}
    save={pin}
    close={() => (form = null)}
    fields={[
      { key: 'pin', label: t('Neue PIN'), type: 'password', pin: true, max: 6, placeholder: t('4 bis 6 Ziffern') },
      { key: 'rep', label: t('PIN wiederholen'), type: 'password', pin: true, max: 6 },
      { key: 'password', label: t('Dein Passwort'), type: 'password', autocomplete: 'current-password' }
    ]}
  />
{:else if form === 'nopin'}
  <Form
    title={t('PIN entfernen')}
    ok={t('Entfernen')}
    warn
    said={t('PIN entfernt')}
    save={(v) => keepPin(null, v.password)}
    close={() => (form = null)}
    fields={[{ key: 'password', label: t('Dein Passwort'), type: 'password', autocomplete: 'current-password' }]}
  />
{/if}
