<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { session } from '#lib/state/session.svelte';
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { MetadataChoice } from '#lib/api/import';
  import { t } from '#lib/i18n';
  import StepLibraries from '#lib/setup/StepLibraries.svelte';
  import StepLanguage from '#lib/setup/StepLanguage.svelte';
  import ImportFlow from '#lib/import/ImportFlow.svelte';
  import Gate from '#lib/gate/Gate.svelte';
  import { clock } from '#lib/gate/rules';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import State from '#lib/parts/State.svelte';
  import StepDone from '#lib/setup/StepDone.svelte';
  import { STEPS, entryFor, keepStep, keptStep, nextStep, prevStep, type Step } from '#lib/setup/wizard';

  const MIN_PASSWORD = 8; // the engine's own minimum (engine-auth)
  const RETRY_MS = 15_000;

  // First run as ONE state: asking the server, ready for the key, or the server can not be reached.
  type Probe = { kind: 'checking' } | { kind: 'ready' } | { kind: 'offline' };
  let probe = $state<Probe>({ kind: 'checking' });
  // The form: idle, busy, failed with a message, or told to wait a moment (rate limit / busy server).
  type Form = { kind: 'idle' } | { kind: 'busy' } | { kind: 'failed'; message: string } | { kind: 'wait'; message: string; until: number };
  let form = $state<Form>({ kind: 'idle' });
  // Which screen of the wizard: the account first, then steps 2-5 (the person is signed in from step 2 on).
  let stage = $state<'account' | Step>('account');
  const at = (s: Step) => {
    stage = s;
    keepStep(s);
  };
  const go = (n: 'next' | 'prev') => {
    if (stage !== 'account') at(n === 'next' ? nextStep(stage) : prevStep(stage));
  };
  let moving = $state(''); // the import names its own pages
  // The metadata language an old Jellyfin brought along.
  let taken = $state<MetadataChoice | null>(null);
  let key = $state('');
  let name = $state('');
  let password = $state('');
  let keyField: HTMLInputElement | undefined = $state();
  let passwordField: HTMLInputElement | undefined = $state();
  let reading = $state(true); // folders were named, so the server reads them
  let now = $state(Date.now());
  const waiting = $derived(form.kind === 'wait' && now < form.until);

  async function check() {
    probe = { kind: 'checking' };
    try {
      const x = await v1.system();
      // Setup finished (or nobody signed in): sign-in. Setup still pending and the admin is signed in: go on at the step this browser was at.
      const entry = entryFor(x, session.signedIn);
      if (entry !== 'resume' && !x.setupPending) keepStep(null);
      if (entry === 'login') return void (await goto(resolve('/login'), { replace: true }));
      if (entry === 'resume') {
        at(keptStep() ?? STEPS[0]);
        return;
      }
      probe = { kind: 'ready' };
    } catch {
      probe = { kind: 'offline' };
    }
  }
  onMount(() => {
    void check();
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(tick);
  });

  const wait = $derived(form.kind === 'wait' ? Math.max(0, Math.ceil((form.until - now) / 1000)) : 0);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (form.kind === 'busy' || waiting) return;
    if ([...password].length < MIN_PASSWORD) {
      form = { kind: 'failed', message: t('Das Passwort ist zu kurz oder der Name fehlt.') };
      return;
    }
    form = { kind: 'busy' };
    const typed = password;
    password = ''; // never kept after a try, right or wrong
    try {
      const r = await v1.setup(key, name.trim(), typed);
      await session.adopt(r.token, r.user);
      key = '';
      at(STEPS[0]);
    } catch (err) {
      if (err instanceof ApiError && (err.code === 'rate_limited' || err.code === 'overloaded')) {
        now = Date.now();
        form = {
          kind: 'wait',
          until: now + (err.retryAfter ? err.retryAfter * 1000 : RETRY_MS),
          message: err.code === 'rate_limited' ? t('Zu viele Versuche. Gleich geht es wieder.') : t('Der Server ist gerade ausgelastet. Gleich geht es wieder.')
        };
        return;
      }
      const message =
        err instanceof ApiError && err.code === 'forbidden'
          ? t('Der Schlüssel stimmt nicht.')
          : err instanceof ApiError && err.code === 'invalid_request'
            ? t('Das Passwort ist zu kurz oder der Name fehlt.')
            : err instanceof ApiError && err.code === 'conflict'
              ? t('Einrichten geht hier nicht: Es gibt schon ein Konto.')
              : err instanceof ApiError && err.kind === 'offline'
                ? t('Keine Verbindung. Versuch es gleich noch mal.')
                : t('Das Einrichten hat nicht geklappt. Versuch es gleich noch mal.');
      form = { kind: 'failed', message };
      (err instanceof ApiError && err.code === 'forbidden' ? keyField : passwordField)?.focus({ preventScroll: true });
      // There is an account: perhaps this one, and only the answer got lost. Then it signs in, and the set-up goes on.
      if (err instanceof ApiError && (err.code === 'conflict' || err.code === 'not_found')) void check();
    }
  }

  const title = $derived(
    stage === 'libraries' ? t('Deine Medien') : stage === 'language' ? t('Sprache für Titel und Beschreibungen') : stage === 'done' ? t('Alles bereit') : stage === 'import' ? moving || t('Kommst du von Jellyfin?') : probe.kind === 'offline' ? undefined : probe.kind === 'checking' ? '' : t('Dein Konto')
  );
  const clean = <T,>(v: T): T => {
    if (form.kind === 'failed') form = { kind: 'idle' };
    return v;
  };
</script>

<svelte:head><title>{t('Swiftly einrichten')} · Swiftly</title></svelte:head>

<Gate {title} at={stage === 'account' ? probe.kind : stage} busy={stage === 'account' && probe.kind === 'checking'} back={stage === 'libraries' || stage === 'language' ? () => go('prev') : undefined}>
  {#if stage === 'libraries'}<StepLibraries done={(named) => ((reading = named), go('next'))} />
  {:else if stage === 'language'}<StepLanguage {taken} done={() => go('next')} />
  {:else if stage === 'import'}
    <ImportFlow ontitle={(x) => (moving = x)} onfinish={() => go('next')} onskip={() => go('next')} onlanguage={(l) => (taken = l.action === 'take' && l.language ? { language: l.language, country: l.country ?? '' } : null)} />
  {:else if stage === 'done'}<StepDone {reading} done={() => (keepStep(null), goto(resolve('/'), { replace: true }))} />
  {:else if probe.kind === 'offline'}
    <State n="nowifi" title={t('Server antwortet nicht')} text={t('Läuft er noch, oder hängt das WLAN?')} alert>
      {#snippet ways()}<Btn compact n="reload" onclick={check}>{t('Nochmal versuchen')}</Btn>{/snippet}
    </State>
  {:else if probe.kind === 'ready'}
    <form class="gate-form" onsubmit={submit}>
      <Field bind:el={keyField} n="key" label={t('Setup-Schlüssel')} autocomplete="off" autocapitalize="none" spellcheck="false" enterkeyhint="next" bind:value={() => key, (v) => (key = clean(v))} />
      <p class="gate-say">{t('Steht in der Datei setup-token im Config-Ordner.')} {t('Oder lass ihn dir von Docker zeigen:')} <b>docker compose exec swiftly-engine cat /config/setup-token</b></p>
      <Field n="person" label={t('Name')} autocomplete="username" autocapitalize="none" spellcheck="false" enterkeyhint="next" bind:value={() => name, (v) => (name = clean(v))} />
      <Field bind:el={passwordField} n="lock" label={t('Passwort')} type="password" autocomplete="new-password" enterkeyhint="go" bind:value={() => password, (v) => (password = clean(v))} />
      <p class="gate-say">{t('Mindestens 8 Zeichen.')}</p>
      {#if form.kind === 'failed'}<p class="s-err" role="alert">{form.message}</p>{:else if form.kind === 'wait' && waiting}<p class="s-err" role="alert">{form.message} {t('Nochmal in {time}', { time: clock(wait) })}</p>{/if}
      <Btn type="submit" class="s-send" busy={form.kind === 'busy'} disabled={waiting || !key.trim() || !name.trim() || [...password].length < MIN_PASSWORD}>{t('Weiter')}</Btn>
    </form>
  {/if}
</Gate>
