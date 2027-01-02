<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { quickConnect, v1 } from '#lib/api/client';
  import type { PublicUser } from '#lib/api/auth';
  import { session } from '#lib/state/session.svelte';
  import { forgetQc } from '#lib/state/qc-code';
  import { settle } from '#lib/state/load';
  import Gate from '#lib/gate/Gate.svelte';
  import Quick from '#lib/gate/Quick.svelte';
  import { PIN_MAX, PIN_MIN, clock, firstPage, pageOf, pinOnly, refused, type Page } from '#lib/gate/rules';
  import Btn from '#lib/parts/Btn.svelte';
  import Face from '#lib/parts/Face.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { t } from '#lib/i18n';
  import { awayText, awayTitle } from '#lib/state/starting.svelte';

  // Which page: asking the server, no answer, or one of the ways in.
  let at = $state<'asking' | 'offline' | Page>('asking');
  let people = $state<PublicUser[]>([]);
  let who = $state<PublicUser | null>(null);
  let server = $state('Swiftly');
  let phone = $state(false); // signing in with the phone is on at this server
  let name = $state('');
  // The password or PIN lives only in the field, until the try is sent.
  let secret = $state('');
  let busy = $state(false);
  let problem = $state('');
  let until = $state(0); // too many tries: the server takes the next one then
  let now = $state(Date.now());
  const wait = $derived(Math.max(0, Math.ceil((until - now) / 1000)));
  const err = $derived(wait ? t('Zu viele Versuche. Nochmal in {time}.', { time: clock(wait) }) : problem);
  let field: HTMLInputElement | undefined = $state();
  let again: HTMLInputElement | undefined = $state(); // the password beside the name: a refused try empties it

  async function ask() {
    at = 'asking';
    const sys = await settle(v1.system);
    if (sys.kind === 'offline') return void (at = 'offline');
    if (sys.kind === 'ready') {
      // A server that has no admin yet sends the visitor to the first set-up.
      if (sys.data.setupRequired) return void goto(resolve('/setup'), { replace: true });
      server = sys.data.name || 'Swiftly';
    }
    people = await v1.household().catch(() => []);
    show(firstPage(people));
  }
  onMount(() => {
    if (session.signedIn) return void goto(resolve('/'), { replace: true });
    void ask();
    quickConnect.enabled().then((on) => (phone = on), () => {});
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(tick);
  });

  function show(p: Page) {
    secret = '';
    problem = '';
    until = 0;
    at = p;
  }
  // A mouse means a keyboard: the first empty field is ready to type in. On a phone the keyboard would jump up.
  $effect(() => {
    if (field && matchMedia('(hover: hover)').matches) field.focus({ preventScroll: true });
  });

  function pick(p: PublicUser) {
    if (busy) return;
    who = p;
    const next = pageOf(p);
    if (next === 'open') void enter('open');
    else show(next);
  }

  async function enter(way: 'pin' | 'password' | 'name' | 'open') {
    if (busy || wait) return;
    busy = true;
    problem = '';
    const typed = secret;
    try {
      await session.signIn(way === 'name' ? name.trim() : (who?.name ?? ''), typed);
      secret = '';
      forgetQc();
      await goto(resolve('/'), { replace: true });
    } catch (e) {
      secret = '';
      const no = refused(e, way);
      problem = no.text;
      now = Date.now();
      until = no.wait ? now + no.wait * 1000 : 0;
      busy = false;
      (way === 'name' ? again : field)?.focus({ preventScroll: true });
    }
  }
  const submit = (way: 'pin' | 'password' | 'name') => (e: SubmitEvent) => {
    e.preventDefault();
    void enter(way);
  };
  const back = $derived(at === 'pin' || at === 'password' || at === 'quick' || (at === 'name' && people.length > 0) ? () => show(firstPage(people)) : undefined);
  const title = $derived(at === 'offline' ? undefined : at === 'asking' ? '' : at === 'who' ? t('Wer schaut?') : at === 'name' ? t('Bei {server} anmelden', { server }) : at === 'quick' ? t('Mit dem Handy') : (who?.name ?? ''));
</script>

<svelte:head><title>{t('Anmelden')} · Swiftly</title></svelte:head>

{#snippet face()}{#if who}<Face name={who.name} id={who.id} picture={who.hasAvatar} size={112} />{/if}{/snippet}
{#snippet problemLine()}{#if err}<p class="s-err" role="alert">{err}</p>{/if}{/snippet}
{#snippet byPhone()}{#if phone}<Btn kind="word" onclick={() => show('quick')}>{t('Mit dem Handy anmelden')}</Btn>{/if}{/snippet}

<Gate {title} {at} {back} wide={at === 'who'} busy={at === 'asking'} head={at === 'pin' || at === 'password' ? face : undefined}>
  {#if at === 'offline'}
    <State n="nowifi" title={awayTitle()} text={awayText()} alert>
      {#snippet ways()}<Btn compact n="reload" onclick={ask}>{t('Nochmal versuchen')}</Btn>{/snippet}
    </State>
  {:else if at === 'who'}
    <div class="faces">
      {#each people as p (p.id)}
        <button type="button" class="s-press" aria-busy={(busy && who === p) || undefined} onclick={() => pick(p)}>
          <Face name={p.name} id={p.id} picture={p.hasAvatar} size={140} /><b><span>{p.name}</span>{#if p.hasPin}<Sign n="lock" />{/if}</b>
        </button>
      {/each}
      <button type="button" class="s-press" onclick={() => show('name')}><span class="s-face new"><Sign n="plus" /></span><b>{t('Andere Person')}</b></button>
    </div>
    {@render problemLine()}
    {@render byPhone()}
  {:else if at === 'pin'}
    <form class="gate-form" onsubmit={submit('pin')}>
      <!-- one-time-code: the browser must not offer to keep a PIN. -->
      <Field bind:el={field} n="lock" label="PIN" type="password" pin autocomplete="one-time-code" maxlength={PIN_MAX} disabled={wait > 0} readonly={busy} bind:value={() => secret, (v) => ((secret = pinOnly(v)), (problem = ''))} />
      {@render problemLine()}
      <Btn type="submit" class="s-send" {busy} disabled={wait > 0 || secret.length < PIN_MIN}>{t('Weiter')}</Btn>
    </form>
  {:else if at === 'password'}
    <form class="gate-form" onsubmit={submit('password')}>
      <input class="gate-name" type="text" autocomplete="username" value={who?.name} readonly tabindex="-1" aria-hidden="true" />
      <Field bind:el={field} n="lock" label={t('Passwort')} type="password" autocomplete="current-password" disabled={wait > 0} readonly={busy} bind:value={() => secret, (v) => ((secret = v), (problem = ''))} />
      {@render problemLine()}
      {@render byPhone()}
      <Btn type="submit" class="s-send" {busy} disabled={wait > 0 || !secret}>{t('Anmelden')}</Btn>
    </form>
  {:else if at === 'name'}
    <form class="gate-form" onsubmit={submit('name')}>
      <Field bind:el={field} n="person" label={t('Name')} autocomplete="username" autocapitalize="none" spellcheck="false" readonly={busy} bind:value={() => name, (v) => ((name = v), (problem = ''))} />
      <Field bind:el={again} n="lock" label={t('Passwort')} type="password" autocomplete="current-password" disabled={wait > 0} readonly={busy} bind:value={() => secret, (v) => ((secret = v), (problem = ''))} />
      {@render problemLine()}
      {@render byPhone()}
      <!-- Without a password too: an account may have none at home. -->
      <Btn type="submit" class="s-send" {busy} disabled={wait > 0 || !name.trim()}>{t('Anmelden')}</Btn>
    </form>
  {:else if at === 'quick'}
    <Quick done={() => goto(resolve('/'), { replace: true })} />
  {/if}
</Gate>

<style>
  .faces {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    justify-content: center;
    gap: var(--p-28) var(--p-24);
    margin: var(--p-28) 0 var(--p-24);
  }

  .faces b {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--p-5);
    max-width: var(--p-140);
    margin-top: var(--p-12);
    font-weight: 500;
    line-height: var(--p-18);

    --s: var(--p-13);
  }

  .faces b span {
    overflow-wrap: anywhere;
  }

  .faces b :global(.s-g) {
    flex: none;
    color: var(--color-text-tertiary);
  }

  .new {
    --f: var(--p-140);
    --s: var(--p-26);

    border: 1.5px solid var(--white-14);
    background: none;
  }

  @media (hover: hover) {
    .faces button:hover :global(.s-face) {
      background: var(--color-surface-pressed);
    }
  }

  @media (max-width: 759px) {
    .faces {
      gap: var(--p-24) var(--p-20);
    }

    .faces :global(.s-face) {
      --f: var(--p-112) !important;
    }

    .faces b {
      max-width: var(--p-112);
    }
  }
</style>
