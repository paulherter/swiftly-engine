<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import { session } from '#lib/state/session.svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import { queryParam } from '#lib/format';
  import Gate from '#lib/gate/Gate.svelte';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import State from '#lib/parts/State.svelte';
  import { t } from '#lib/i18n';

  const MIN = 8; // the engine's rule; shorter answers 400 and keeps the link
  const token = queryParam(page.url, 'token').trim();

  // One state for the whole page: checking the link, asking for a password, or one of the dead ends.
  type View =
    | { kind: 'checking' }
    | { kind: 'ask'; name: string }
    | { kind: 'gone' } // 410: used or expired
    | { kind: 'unknown' } // 404 or no token at all
    | { kind: 'offline' }
    | { kind: 'signin' }; // password set, the automatic sign-in failed
  let view = $state<View>({ kind: 'checking' });
  let password = $state('');
  let again = $state('');
  let busy = $state(false);
  let problem = $state('');
  const long = (p: string) => [...p].length >= MIN;

  async function check() {
    if (!token) return void (view = { kind: 'unknown' });
    view = { kind: 'checking' };
    try {
      view = { kind: 'ask', name: (await v1.inviteInfo(token)).userName };
    } catch (e) {
      view = { kind: !(e instanceof ApiError) || e.kind === 'offline' ? 'offline' : e.code === 'invite_gone' ? 'gone' : 'unknown' };
    }
  }
  onMount(() => void check());

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (view.kind !== 'ask' || busy) return;
    if (password !== again) return void (problem = t('Die beiden Passwörter sind nicht gleich.'));
    const { name } = view;
    const typed = password;
    busy = true;
    problem = '';
    password = again = ''; // never kept after a try, right or wrong
    try {
      await v1.claimInvite(token, typed);
    } catch (err) {
      busy = false;
      if (err instanceof ApiError && err.code === 'invite_gone') view = { kind: 'gone' };
      else problem = err instanceof ApiError && err.kind === 'server' && err.code !== 'not_found' ? t('Das Passwort braucht mindestens 8 Zeichen.') : t('Keine Verbindung. Versuch es gleich noch mal.');
      return;
    }
    try {
      await session.signIn(name, typed);
      await goto(resolve('/'), { replace: true });
    } catch {
      view = { kind: 'signin' };
    }
  }
</script>

<svelte:head><title>{t('Passwort setzen')} · Swiftly</title></svelte:head>

{#snippet toSignIn()}<Btn compact href={resolve('/login')}>{t('Zur Anmeldung')}</Btn>{/snippet}

<Gate title={view.kind === 'ask' ? t('Hallo {name}', { name: view.name }) : view.kind === 'checking' ? '' : undefined} at={view.kind} busy={view.kind === 'checking'}>
  {#if view.kind === 'ask'}
    <form class="gate-form" onsubmit={submit}>
      <input class="gate-name" type="text" autocomplete="username" value={view.name} readonly tabindex="-1" aria-hidden="true" />
      <Field n="lock" label={t('Passwort')} type="password" autocomplete="new-password" readonly={busy} bind:value={() => password, (v) => ((password = v), (problem = ''))} />
      <p class="gate-say">{t('Mindestens 8 Zeichen.')}</p>
      <Field n="lock" label={t('Passwort wiederholen')} type="password" autocomplete="new-password" readonly={busy} bind:value={() => again, (v) => ((again = v), (problem = ''))} />
      {#if problem}<p class="s-err" role="alert">{problem}</p>{/if}
      <Btn type="submit" class="s-send" {busy} disabled={!long(password) || !long(again)}>{t('Passwort setzen')}</Btn>
    </form>
  {:else if view.kind === 'gone'}<State n="clock" title={t('Dieser Link gilt nicht mehr')} text={t('Lass dir einen neuen schicken.')} />
  {:else if view.kind === 'unknown'}<State n="unlink" title={t('Diesen Link gibt es nicht')} text={t('Lass dir einen neuen schicken.')} />
  {:else if view.kind === 'offline'}
    <State n="nowifi" title={t('Server antwortet nicht')} text={t('Läuft er noch, oder hängt das WLAN?')} alert>
      {#snippet ways()}<Btn compact n="reload" onclick={check}>{t('Nochmal versuchen')}</Btn>{/snippet}
    </State>
  {:else if view.kind === 'signin'}<State n="check" title={t('Dein Passwort ist gesetzt')} ways={toSignIn} />{/if}
</Gate>
