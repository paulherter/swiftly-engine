<script lang="ts">
  import { onMount } from 'svelte';
  import qrcode from 'qrcode-generator';
  import { ApiError, quickConnect, root, type QcStart } from '../api/client';
  import { session } from '../state/session.svelte';
  import { QC_TTL_MS, forgetQc, keepQc, pollStep, readQc } from '../state/qc-code';
  import { qcStartError } from './qc-text';
  import { clock } from './rules';
  import Btn from '../parts/Btn.svelte';
  import { t } from '../i18n';

  // Signing in with a phone that is signed in already: it approves the code shown here (Quick Connect).
  let { done }: { done: () => void } = $props();
  type Code = { kind: 'starting' } | { kind: 'waiting'; code: string; qr: { size: number; path: string }; endsAt: number } | { kind: 'approved' } | { kind: 'expired' } | { kind: 'error'; message: string };
  let qc = $state<Code>({ kind: 'starting' });
  let now = $state(Date.now());
  let run = 0; // a newer start makes older polls stop
  const POLL_MS = 2000;

  /** What the phone reads: the server's address and the code. */
  function drawn(code: string) {
    const q = qrcode(0, 'M');
    q.addData(`swiftly://connect?server=${encodeURIComponent(root())}&code=${code}`);
    q.make();
    const n = q.getModuleCount();
    let path = '';
    for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (q.isDark(r, c)) path += `M${c} ${r}h1v1h-1z`;
    return { size: n, path };
  }

  async function start() {
    const me = ++run;
    qc = { kind: 'starting' };
    let open: QcStart;
    try {
      open = readQc(Date.now()) ?? (await quickConnect.initiate());
      keepQc(open);
    } catch (e) {
      if (me === run) qc = { kind: 'error', message: qcStartError(e) };
      return;
    }
    if (me !== run) return;
    const endsAt = open.startedAt + QC_TTL_MS;
    now = Date.now();
    qc = { kind: 'waiting', code: open.code, qr: drawn(open.code), endsAt };
    while (me === run) {
      await new Promise((r) => setTimeout(r, POLL_MS));
      now = Date.now();
      const step = pollStep({ current: me === run, now, endsAt, tabHidden: document.hidden });
      if (step === 'stop') return;
      if (step === 'expire') return gone();
      if (step === 'skip') continue;
      try {
        if (!(await quickConnect.approved(open.secret))) continue;
      } catch (e) {
        if (me === run && e instanceof ApiError && e.kind === 'server') return gone();
        continue; // offline for a moment: ask again until the code runs out
      }
      if (me !== run) return; // left while the answer was on its way
      qc = { kind: 'approved' };
      forgetQc(); // used up: the next visit asks for a new one instead of polling this one (404)
      try {
        const r = await quickConnect.collect(open.secret);
        await session.adopt(r.token, r.user);
        done();
      } catch {
        if (me === run) qc = { kind: 'error', message: t('Anmelden mit dem Handy ging nicht. Nimm Name und Passwort.') };
      }
      return;
    }
  }
  function gone() {
    forgetQc();
    qc = { kind: 'expired' };
  }

  onMount(() => {
    void start();
    const tick = setInterval(() => (now = Date.now()), 1000);
    return () => {
      run++; // stops a running poll
      clearInterval(tick);
    };
  });
  const left = $derived(qc.kind === 'waiting' ? Math.max(0, Math.ceil((qc.endsAt - now) / 1000)) : 0);
</script>

{#if qc.kind === 'waiting'}
  <svg class="qr s-c" viewBox="-2 -2 {qc.qr.size + 4} {qc.qr.size + 4}" role="img" aria-label={t('QR-Code')} shape-rendering="crispEdges"><path d={qc.qr.path} /></svg>
  <div class="digits" role="img" aria-label={qc.code}>{#each qc.code as d, i (i)}{#if i === 3}<i></i>{/if}<span class="s-c">{d}</span>{/each}</div>
  <p class="gate-say num">{t('Neuer Code in {time}', { time: clock(left) })}</p>
{:else if qc.kind === 'starting'}
  <div class="qr s-c s-sk" aria-busy="true" aria-label={t('Code wird geholt')}></div>
  <div class="digits" aria-hidden="true">{#each Array(6) as _, i (i)}{#if i === 3}<i></i>{/if}<span class="s-c"></span>{/each}</div>
{:else if qc.kind === 'approved'}
  <p class="gate-say big" role="status">{t('Freigegeben. Du wirst angemeldet.')}</p>
{:else}
  <p class="gate-say big" role="alert">{qc.kind === 'expired' ? t('Der Code ist abgelaufen.') : qc.message}</p>
  <Btn n="reload" onclick={start}>{qc.kind === 'expired' ? t('Neuen Code holen') : t('Nochmal versuchen')}</Btn>
{/if}

<style>
  .qr {
    --r: var(--r-l);

    display: block;
    width: var(--p-196);
    height: var(--p-196);
    margin: var(--p-28) 0 var(--p-24);
    background: var(--color-text-on-glass);
    fill: var(--color-surface-base);
  }

  .qr.s-sk {
    background: var(--color-surface-control);
  }

  .digits {
    display: flex;
    gap: var(--p-6);
    margin-bottom: var(--p-14);
  }

  .digits span {
    --r: var(--r-row);

    display: grid;
    place-items: center;
    width: var(--p-44);
    height: var(--p-58);
    background: var(--color-surface-control);
    font-size: var(--p-32);
    font-weight: 600;
    line-height: 1;
  }

  .digits i {
    width: var(--p-10);
  }

  .num {
    font-variant-numeric: tabular-nums;
  }
</style>
