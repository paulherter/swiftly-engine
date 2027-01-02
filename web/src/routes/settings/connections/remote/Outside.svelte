<script lang="ts">
  // The way in from outside: the domain, who does its HTTPS, whether it works, and the proxy in front.
  import { onMount } from 'svelte';
  import { admin, type Outside, type OutsideChange } from '#lib/api/admin';
  import { ApiError } from '#lib/api/core';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Row from '#lib/parts/Row.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { outsideCode, outsideWhy, tlsWord } from '#lib/settings/outside-rules';
  import { href } from '#lib/settings/pages';
  import { day, dayTime } from '#lib/settings/when';

  let { first, seen, forwardedHost }: { first: Outside; seen: boolean; forwardedHost: string | null } = $props();
  // svelte-ignore state_referenced_locally
  let o = $state(first);
  let form = $state<'' | 'domain' | 'files' | 'terms'>('');
  let busy = $state(false);

  // A certificate takes up to some minutes: the page looks again until it is settled.
  onMount(() => {
    const clock = setInterval(() => {
      if (o.state === 'checking' && !busy) void admin.outside().then((n) => (o = n), () => {});
    }, 2000);
    return () => clearInterval(clock);
  });

  async function change(c: OutsideChange): Promise<string | void> {
    try {
      o = await admin.setOutside(c);
    } catch (e) {
      const code = e instanceof ApiError ? outsideCode(e.message) : '';
      return outsideWhy(code, { ...o, tls: c.tls ?? o.tls }, t);
    }
  }
  /** Without a sheet to say it in. */
  async function turn(c: OutsideChange) {
    const wrong = await change(c);
    if (wrong) toast(wrong, 'warn');
  }
  async function again() {
    if (busy) return;
    busy = true;
    o.state = 'checking';
    try {
      o = await admin.checkOutside();
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
      o = await admin.outside().catch(() => o);
    }
    busy = false;
  }
  function pickTls(at: HTMLElement) {
    openMenu(at, {
      title: t('HTTPS'),
      rows: [
        { label: tlsWord('proxy', t), on: o.tls === 'proxy', pick: () => void turn({ tls: 'proxy' }) },
        { label: tlsWord('own', t), on: o.tls === 'own', pick: () => (o.termsAccepted ? void turn({ tls: 'own' }) : (form = 'terms')) },
        { label: tlsWord('files', t), on: o.tls === 'files', pick: () => (form = 'files') }
      ]
    });
  }
  async function trust(address: string) {
    try {
      o = await admin.trustProxy(address);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function distrust(address: string) {
    if (!(await ask(t('Proxy {address} entfernen?', { address }), t('Entfernen'), { text: t('Wer über ihn kommt, zählt dann als außen.') }))) return;
    try {
      o = await admin.distrustProxy(address);
    } catch {
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const met = $derived(o.proxy && !o.trusted.includes(o.proxy.address) ? o.proxy : null);
  const until = $derived(o.validUntil ? t('Zertifikat bis {date}', { date: day(o.validUntil) }) : undefined);
</script>

<Cells title={t('Von unterwegs')}>
  <Cell n="globe" title={t('Eigene Domain')} value={o.domain || t('Keine')} verb={o.domain ? t('Ändern') : t('Eintragen')} end="go" onclick={() => (form = 'domain')} />
  {#if o.domain}
    <Cell n="lock" title={t('HTTPS')} value={tlsWord(o.tls, t)} end="menu" onclick={(e) => pickTls(e.currentTarget)} />
    {#if o.state === 'checking'}<Cell n="clock" title={t('Wird geprüft')} />
    {:else if o.state === 'ok'}<Cell n="checkC" title={t('Erreichbar')} sub={until} verb={t('Erneut prüfen')} onclick={() => void again()}>{#snippet tail()}<Sign n="reload" />{/snippet}</Cell>
    {:else}<Cell n="warnO" title={t('Nicht erreichbar')} sub={outsideWhy(o.reason ?? '', o, t)} badSub verb={t('Erneut prüfen')} onclick={() => void again()}>{#snippet tail()}<Sign n="reload" />{/snippet}</Cell>
      {#if o.nextTry}<Cell n="clock" title={t('Nächster Versuch')} value={dayTime(o.nextTry)} />{/if}{/if}
    {#if o.tls !== 'proxy'}<Cell n="plug" title={t('Port im Router')} value={`443 → ${o.httpsPort}`} />{/if}
  {:else if !met && !o.trusted.length}
    <Cell n="link" title={t('Adresse von außen')} sub={seen ? (forwardedHost ?? t('Erkannt')) : t('Noch nicht gesehen')} />
  {/if}
  {#if met?.state === 'new'}{@const a = met.address}<Cell n="link" title={t('Proxy {address}', { address: a })} sub={t('Noch nicht vertraut')} badSub value={t('Vertrauen')} verb={t('Vertrauen')} onclick={() => void trust(a)} />
  {:else if met?.state === 'quiet'}<Cell n="link" title={t('Proxy {address}', { address: met.address })} sub={t('Er sagt nicht, wer kommt. Stell ihn so ein, dass er X-Forwarded-For mitschickt.')} badSub />
  {:else if met}<Cell n="link" title={t('Proxy {address}', { address: met.address })} value={t('Vertraut')} />{/if}
  {#each o.trusted as a (a)}<Cell n="link" title={t('Proxy {address}', { address: a })} value={t('Vertraut')} verb={t('Entfernen')} onclick={() => void distrust(a)} />{/each}
</Cells>

{#if o.domain && (o.weak.length || o.open)}
  <Cells title={t('Konten')}>
    {#each o.weak as p (p.id)}<Cell n="warnO" title={p.name} sub={t('Passwort leicht zu erraten')} badSub end="go" href={href(`people/${p.id}`)} />{/each}
    {#if o.open}<Cell n="lockOpen" title={t('Ohne Passwort')} sub={o.open === 1 ? t('1 Konto') : t('{n} Konten', { n: o.open })} value={t('Nur zu Hause')} />{/if}
  </Cells>
{/if}

{#if form === 'domain'}
  <Form title={t('Eigene Domain')} ok={t('Speichern')} fields={[{ key: 'domain', label: t('Domain'), type: 'url', value: o.domain, placeholder: 'film.example.org', may: true, max: 300 }]} save={(v) => change({ domain: v.domain })} close={() => (form = '')} />
{:else if form === 'files'}
  <Form title={t('Eigene Dateien')} ok={t('Speichern')} fields={[{ key: 'certFile', label: t('Zertifikat'), value: o.certFile, placeholder: '/certs/fullchain.pem', max: 1024 }, { key: 'keyFile', label: t('Schlüssel'), value: o.keyFile, placeholder: '/certs/privkey.pem', max: 1024 }]} save={(v) => change({ tls: 'files', certFile: v.certFile, keyFile: v.keyFile })} close={() => (form = '')} />
{:else if form === 'terms'}
  <Sheet title={t('Let’s Encrypt')} close={() => (form = '')}>
    <p class="s-say">{t('Let’s Encrypt stellt das Zertifikat kostenlos aus. Der Name deiner Domain steht danach in einem öffentlichen Verzeichnis.')}</p>
    <Row n="external" title={t('Nutzungsbedingungen lesen')} onclick={() => window.open('https://letsencrypt.org/repository/', '_blank', 'noopener')} />
    {#snippet end()}
      <button type="button" onclick={() => (form = '')}>{t('Abbrechen')}</button>
      <button type="button" onclick={() => { form = ''; void turn({ tls: 'own', acceptTerms: true }); }}>{t('Annehmen')}</button>
    {/snippet}
  </Sheet>
{/if}
