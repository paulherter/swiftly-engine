<script lang="ts">
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onDestroy } from 'svelte';
  import Gate from '#lib/gate/Gate.svelte';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Sheet from '#lib/parts/Sheet.svelte';
  import Sign from '#lib/parts/Sign.svelte';
  import State from '#lib/parts/State.svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { QcInfo } from '#lib/api/playlists';
  import { session } from '#lib/state/session.svelte';
  import { t } from '#lib/i18n';

  // One state for the whole screen: typing a code, the camera, the confirm sheet, or the end.
  type View =
    | { kind: 'enter'; problem: string; busy: boolean }
    | { kind: 'scan'; problem: string }
    | { kind: 'confirm'; info: QcInfo; busy: boolean; problem: string }
    | { kind: 'done'; device: string };
  let view = $state<View>({ kind: 'enter', problem: '', busy: false });
  let code = $state('');
  let video: HTMLVideoElement | undefined = $state();
  let stream: MediaStream | null = null;
  let timer = 0;

  // "123456" shows as "123 456"; only digits stay.
  const shown = (c: string) => (c.length > 3 ? `${c.slice(0, 3)} ${c.slice(3)}` : c);
  function typed(v: string) {
    code = v.replace(/\D/g, '').slice(0, 6);
    if (view.kind === 'enter' && view.problem) view = { kind: 'enter', busy: false, problem: '' };
  }
  let field: HTMLInputElement | undefined = $state();
  $effect(() => {
    if (field && matchMedia('(hover: hover)').matches) field.focus({ preventScroll: true });
  });

  async function lookup(c: string) {
    if (c.length !== 6) {
      view = { kind: 'enter', busy: false, problem: t('Der Code hat sechs Ziffern.') };
      return;
    }
    view = { kind: 'enter', busy: true, problem: '' };
    try {
      const info = await v1.qcInfo(c);
      if (info.approved) throw new ApiError('server', '', 'not_found');
      view = { kind: 'confirm', info, busy: false, problem: '' };
    } catch (e) {
      view = { kind: 'enter', busy: false, problem: e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Der Code gilt nicht (mehr). Tipp ihn genau so ab, wie das Gerät ihn zeigt. Er gilt nur 5 Minuten.') };
    }
  }
  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (view.kind === 'enter' && !view.busy) void lookup(code);
  }

  async function approve() {
    if (view.kind !== 'confirm' || view.busy) return;
    const { info } = view;
    view = { kind: 'confirm', info, busy: true, problem: '' };
    try {
      await v1.qcApprove(info.code);
      view = { kind: 'done', device: info.deviceName };
    } catch (e) {
      view = { kind: 'confirm', info, busy: false, problem: e instanceof ApiError && e.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Der Code gilt nicht (mehr). Tipp ihn genau so ab, wie das Gerät ihn zeigt. Er gilt nur 5 Minuten.') };
    }
  }
  // Cancelling tells the device no, so its code is not left open.
  function cancel() {
    if (view.kind === 'confirm') void v1.qcDeny(view.info.code).catch(() => {});
    view = { kind: 'enter', busy: false, problem: '' };
  }
  function again() {
    code = '';
    view = { kind: 'enter', busy: false, problem: '' };
  }

  // Camera: only where the browser can read QR codes itself (no extra library, nothing leaves the page).
  type Detector = { detect: (v: HTMLVideoElement) => Promise<{ rawValue: string }[]> };
  const canScan = typeof window !== 'undefined' && 'BarcodeDetector' in window && !!navigator.mediaDevices?.getUserMedia;
  function stopCamera() {
    clearInterval(timer);
    stream?.getTracks().forEach((tr) => tr.stop());
    stream = null;
  }
  async function scan() {
    view = { kind: 'scan', problem: '' };
    try {
      stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment' } });
      await Promise.resolve();
      if (!video) return stopCamera();
      video.srcObject = stream;
      await video.play();
      const det = new (window as unknown as { BarcodeDetector: new (o: object) => Detector }).BarcodeDetector({ formats: ['qr_code'] });
      timer = window.setInterval(async () => {
        const hit = (await det.detect(video!).catch(() => []))[0]?.rawValue;
        if (!hit) return;
        stopCamera();
        const m = /^swiftly:\/\/quickconnect\?(.*)$/.exec(hit);
        const found = m ? new URLSearchParams(m[1]).get('code') : /^\d{6}$/.test(hit.replace(/\s/g, '')) ? hit.replace(/\s/g, '') : null;
        if (!found) {
          view = { kind: 'enter', busy: false, problem: t('Das war kein Swiftly-Code. Tipp den Code ein.') };
          return;
        }
        code = found;
        void lookup(found);
      }, 250);
    } catch {
      stopCamera();
      view = { kind: 'enter', busy: false, problem: t('Die Kamera lässt sich nicht öffnen. Tipp den Code ein.') };
    }
  }
  function closeCamera() {
    stopCamera();
    view = { kind: 'enter', busy: false, problem: '' };
  }
  onDestroy(stopCamera);

  function back() {
    if (history.length > 1) history.back();
    else void goto(resolve('/'));
  }
</script>

<svelte:head><title>{t('Gerät verbinden')} · Swiftly</title></svelte:head>

{#snippet sign()}<span class="gate-disc"><Sign n="tv" /></span>{/snippet}

<Gate title={view.kind === 'done' ? undefined : t('Gerät verbinden')} at={view.kind === 'confirm' ? 'enter' : view.kind} head={sign} back={view.kind === 'scan' ? closeCamera : back}>
  {#if view.kind === 'done'}
    <State n="check" title={t('Gerät verbunden')} text={t('{device} ist jetzt angemeldet.', { device: view.device })}>
      {#snippet ways()}<Btn compact n="tick" onclick={back}>{t('Fertig')}</Btn><Btn kind="side" compact onclick={again}>{t('Noch ein Gerät')}</Btn>{/snippet}
    </State>
  {:else if view.kind === 'scan'}
    <div class="cam s-c">
      <!-- svelte-ignore a11y_media_has_caption -->
      <video bind:this={video} playsinline muted aria-label={t('Kamera')}></video>
    </div>
  {:else}
    <form class="gate-form" onsubmit={submit}>
      <Field bind:el={field} label={t('Code eingeben')} placeholder="123 456" pin autocomplete="one-time-code" maxlength={7} readonly={view.kind === 'enter' && view.busy} bind:value={() => shown(code), typed} />
      {#if view.kind === 'enter' && view.problem}<p class="s-err" role="alert">{view.problem}</p>{/if}
      {#if canScan}<Btn kind="word" n="scan" onclick={scan}>{t('Code scannen')}</Btn>{/if}
      <Btn type="submit" class="s-send" busy={view.kind === 'enter' && view.busy} disabled={code.length !== 6}>{t('Weiter')}</Btn>
    </form>
  {/if}
</Gate>

{#if view.kind === 'confirm'}
  <Sheet title={t('Dieses Gerät verbinden?')} close={cancel}>
    <div class="s-srow"><Sign n="tv" /><span><b>{view.info.deviceName}</b><small>{[view.info.client, view.info.clientVersion].filter(Boolean).join(' ')}</small></span></div>
    <div class="s-srow"><Sign n="person" /><span><b>{session.user?.name ?? ''}</b><small>{t('Wird auf dem Gerät angemeldet')}</small></span></div>
    {#if view.problem}<p class="s-err bad" role="alert">{view.problem}</p>{/if}
    {#snippet end()}
      <button type="button" class="s-quiet" onclick={cancel}>{t('Abbrechen')}</button>
      <button type="button" disabled={view.kind === 'confirm' && view.busy} onclick={approve}>{t('Verbinden')}</button>
    {/snippet}
  </Sheet>
{/if}

<style>
  .cam {
    --r: var(--r-area);

    width: 100%;
    margin-top: var(--p-24);
    overflow: hidden;
    aspect-ratio: 1;
    background: var(--color-surface-control);
  }

  .cam video {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .bad {
    padding: var(--p-8) var(--p-20) var(--p-14);
  }
</style>
