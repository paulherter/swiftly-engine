<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { admin } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import type { Invite } from '#lib/api/invite';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Face from '#lib/parts/Face.svelte';
  import type { SignName } from '#lib/parts/Sign.svelte';
  import { NO_LOCK, lockAfter } from '#lib/person-limits';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import Form from '#lib/settings/Form.svelte';
  import InviteSheet from '#lib/settings/InviteSheet.svelte';
  import { href } from '#lib/settings/pages';
  import { personLine } from '#lib/settings/person-line';
  import { awayChoices, awayOf, awayPatch, isInvited, isLocked, librariesValue, lockChoices, TOGETHER, youthValue } from '#lib/settings/person-rules';
  import { allowedShort } from '#lib/settings/person-requests';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { unratedGroups } from '#lib/settings/unrated';
  import { session } from '#lib/state/session.svelte';
  import { withoutShelves } from '#lib/state/shelves';

  $effect(() => void (place.title = ''));
  let setting = $state(false);
  let invite = $state<Invite | null>(null);
  const no = () => toast(t('Das hat nicht geklappt'), 'warn');

  async function relink(id: string) {
    if (!(await ask(t('Neuer Einladungslink?'), t('Neuer Link'), { text: t('Der alte Link gilt dann nicht mehr.'), warn: false }))) return;
    try {
      invite = (await admin.createInvites([id]))[0];
    } catch {
      no();
    }
  }
  async function password(v: Record<string, string>) {
    if (v.next.length < 8) return t('Mindestens 8 Zeichen.');
    try {
      await admin.setUserPassword(one.id, v.next);
      void one.again();
    } catch (e) {
      return errorText(e);
    }
  }
  async function lock(name: string) {
    if ((await ask(t('{name} sperren?', { name }), t('Sperren'), { text: t('Meldet {name} überall ab.', { name }) })) && (await one.set({ isDisabled: true }))) void one.again();
  }
  /** Locked by hand and locked after wrong passwords look the same here, so both end. */
  async function unlock(disabled: boolean) {
    try {
      await admin.unlockUser(one.id);
    } catch {
      return no();
    }
    one.put({ lockedUntil: null });
    if (!disabled || (await one.set({ isDisabled: false }))) toast(t('Sperre aufgehoben'));
  }
  async function role(name: string, on: boolean) {
    const yes = on
      ? await ask(t('{name} zum Administrator machen?', { name }), t('Rechte geben'), { text: t('{name} darf dann alles ändern: Einstellungen, Mediatheken und Personen, auch dich. Das gilt sofort, auch auf Geräten, die schon angemeldet sind.', { name }) })
      : await ask(t('{name} die Administratorrechte nehmen?', { name }), t('Rechte nehmen'), { text: t('{name} schaut weiter wie bisher, ändert aber keine Einstellungen des Servers mehr.', { name }) });
    if (!yes) return;
    try {
      await admin.setRole(one.id, on);
      void one.load(one.id);
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  async function drop(name: string) {
    if (!(await ask(t('{name} entfernen?', { name }), t('Entfernen'), { text: t('Konto, Verlauf und Merkliste werden gelöscht. Das lässt sich nicht zurückholen.') }))) return;
    try {
      await admin.deleteUser(one.id);
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(href('people'), { replace: true });
    } catch (e) {
      toast(errorText(e), 'warn');
    }
  }
  type Flag = 'enableMediaPlayback' | 'enableTranscoding' | 'enableLiveTvAccess' | 'enableContentDownloading';
</script>

{#if one.view.kind === 'ready'}
  {@const { p, libraries, rights, music } = one.view.data}
  {@const self = session.user?.id === p.id}
  {@const shown = withoutShelves(libraries).map((l) => l.id)}
  {@const youth = youthValue(p, unratedGroups().map(([id]) => id))}
  {@const to = (s: string) => href(`people/${p.id}/${s}`)}
  {#snippet may(key: Flag, n: SignName, title: string)}<Cell {n} {title} on={p[key]} onclick={() => void one.set({ [key]: !p[key] })} />{/snippet}
  <div class="who">
    <Face name={p.name} id={p.id} picture={p.hasAvatar} size={64} />
    <span><b>{p.name}</b><small class:bad={isLocked(p)}>{personLine(p)}</small></span>
  </div>
  <Cells title={t('Darf')}>
    {@render may('enableMediaPlayback', 'playO', t('Abspielen'))}
    {@render may('enableTranscoding', 'sync', t('Transcoding'))}
    <Choice n="globe" title={t('Von unterwegs')} list={awayChoices(p)} value={awayOf(p)} change={(n) => void one.set(awayPatch(p, n))} />
    {#if p.isAdmin}<Cell n="livetv" title={t('Live TV')} on disabled onclick={() => undefined} />{:else}{@render may('enableLiveTvAccess', 'livetv', t('Live TV'))}{/if}
    {@render may('enableContentDownloading', 'down2', t('Herunterladen'))}
    {#if p.syncPlayAccess}<Choice n="people" title={t('Gemeinsam schauen')} list={TOGETHER().map(([v, name]) => [v, name])} value={p.syncPlayAccess} change={(syncPlayAccess) => void one.set({ syncPlayAccess })} />{/if}
  </Cells>
  <Cells>
    <Cell n="library" title={t('Mediatheken')} value={librariesValue(p.libraries, shown)} end="go" href={to('libraries')} />
    {#if !p.isAdmin || youth !== t('Aus')}<Cell n="users2" title={t('Jugendschutz')} value={youth} end="go" href={to('youth')} />{/if}
    {#if rights || music}<Cell n="requests" title={t('Anfragen')} value={allowedShort({ film: rights?.perm ?? null, music: music?.perm ?? null })} end="go" href={to('requests')} />{/if}
    <Cell n="stack" title={t('Geräte')} value={p.devices.length ? String(p.devices.length) : t('Keine')} end="go" href={to('devices')} />
  </Cells>
  <Cells title={t('Anmeldung')}>
    <Cell n="eye" title={t('Auf der Anmeldeseite zeigen')} on={!p.isHidden} onclick={() => void one.set({ isHidden: !p.isHidden })} />
    <!-- an administrator is never locked out of the whole account -->
    {#if !p.isAdmin}<Choice n="lock" title={t('Nach Fehlversuchen sperren')} level list={lockChoices(p.loginAttemptsBeforeLockout)} value={lockAfter(p.loginAttemptsBeforeLockout) ?? NO_LOCK} change={(n) => void one.set({ loginAttemptsBeforeLockout: n })} />{/if}
  </Cells>
  {#if !self}
    <Cells>
      {#if isInvited(p)}<Cell n="link" title={t('Neuer Einladungslink')} verb={t('Erstellen')} onclick={() => void relink(p.id)} />{/if}
      <Cell n="key" title={t('Neues Passwort setzen')} verb={t('Setzen')} onclick={() => (setting = true)} />
      {#if isLocked(p)}<Cell n="lockOpen" title={t('Sperre aufheben')} verb={t('Aufheben')} onclick={() => void unlock(p.isDisabled)} />
      {:else if !p.isAdmin}<Cell n="lock" title={t('Sperren')} disabled={isInvited(p)} onclick={() => void lock(p.name)} />{/if}
      {#if p.isAdmin}<Cell n="gear" title={t('Administratorrechte nehmen')} verb={t('Nehmen')} onclick={() => void role(p.name, false)} />
      {:else}<Cell n="gear" title={t('Zum Administrator machen')} verb={t('Ernennen')} disabled={isInvited(p) || p.isDisabled} onclick={() => void role(p.name, true)} />{/if}
      <Cell n="trash" tone="kill" title={t('Person entfernen')} onclick={() => void drop(p.name)} />
    </Cells>
  {/if}
  {#if setting}<Form title={t('Neues Passwort für {name}', { name: p.name })} ok={t('Speichern')} said={t('Passwort gesetzt')} fields={[{ key: 'next', label: t('Neues Passwort'), type: 'password', placeholder: t('Mindestens 8 Zeichen'), autocomplete: 'new-password' }]} save={password} close={() => (setting = false)} />{/if}
{/if}
{#if invite}<InviteSheet {invite} close={() => (invite = null)} />{/if}

<style>
  .who {
    display: flex;
    align-items: center;
    gap: var(--p-16);
  }

  .who b {
    display: block;
    font-size: var(--p-20);
    font-weight: 600;
    line-height: var(--p-24);
    letter-spacing: -.14px;
    overflow-wrap: anywhere;
  }

  .who small {
    display: block;
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .who .bad {
    color: var(--color-status-warning);
  }
</style>
