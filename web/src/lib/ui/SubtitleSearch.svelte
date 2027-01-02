<script lang="ts">
  import { onMount } from 'svelte';
  import Sheet from '../parts/Sheet.svelte';
  import Caps from '../parts/Caps.svelte';
  import Row from '../parts/Row.svelte';
  import { admin, type SubtitleHit } from '../api/admin';
  import { SUB_LANGS, subError, subLangName, hitMeta } from '../subtitles-rules';
  import { lang as ui, t } from '../i18n';

  // "Untertitel suchen" for administrators: a language looks on OpenSubtitles at once, a press on a result saves it next to the film.
  // `saved` runs after a download with the line the page shows as a toast.
  let { itemId, title, mediaSourceId, close, saved }: { itemId: string; title: string; mediaSourceId?: string; close: () => void; saved: (message: string) => void } = $props();

  type Found = { kind: 'loading' } | { kind: 'ready'; hits: SubtitleHit[] } | { kind: 'failed'; text: string };
  let lang = $state<string>(ui);
  // One answer per language: going back to one does not ask again.
  let found = $state<Record<string, Found>>({});
  let problem = $state('');
  let busy = $state('');
  const now = $derived(found[lang] ?? { kind: 'loading' });

  async function look(code: string) {
    lang = code;
    problem = '';
    const was = found[code]?.kind;
    if (was === 'ready' || was === 'loading') return;
    found[code] = { kind: 'loading' };
    try {
      found[code] = { kind: 'ready', hits: await admin.subtitleSearch(itemId, [code], mediaSourceId) };
    } catch (err) {
      found[code] = { kind: 'failed', text: subError(err) };
    }
  }
  onMount(() => void look(lang));

  async function take(h: SubtitleHit) {
    if (busy) return;
    busy = h.subtitleId;
    problem = '';
    try {
      const r = await admin.subtitleDownload(itemId, h.subtitleId, mediaSourceId);
      saved(t('Untertitel gespeichert: {lang}', { lang: t(subLangName(r.language)) }));
      close();
    } catch (err) {
      busy = '';
      problem = subError(err);
    }
  }
  // A file somebody has already, in the language that is picked.
  let own = $state<HTMLInputElement>();
  async function put() {
    const file = own?.files?.[0];
    if (!file || busy) return;
    busy = 'own';
    problem = '';
    try {
      await admin.subtitleUpload(itemId, lang, file, mediaSourceId);
      saved(t('Untertitel gespeichert: {lang}', { lang: t(subLangName(lang)) }));
      close();
    } catch (err) {
      busy = '';
      if (own) own.value = '';
      problem = subError(err);
    }
  }
  const about = (h: SubtitleHit) =>
    [h.hashMatch ? t('Passt genau') : '', h.hearingImpaired ? t('Für Hörgeschädigte') : '', h.forced ? t('Nur erzwungene Stellen') : '', h.aiTranslated || h.machineTranslated ? t('Maschinell übersetzt') : '', hitMeta(h)].filter(Boolean).join(' · ');
</script>

<Sheet title={t('Untertitel suchen')} {close}>
  <div class="langs"><Caps label={t('Sprache')} list={SUB_LANGS.map((l) => [l.code, t(l.name)])} value={lang} change={(c) => void look(c)} /></div>
  <Row n="plus" title={t('Eigene Datei')} sub="SRT, VTT, ASS" aria-busy={busy === 'own'} disabled={busy !== '' && busy !== 'own'} onclick={() => own?.click()} />
  <input hidden type="file" accept=".srt,.vtt,.ass,.ssa" bind:this={own} onchange={put} />
  {#if now.kind === 'loading'}
    <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
  {:else if now.kind === 'failed'}
    <p class="s-say" role="alert">{now.text}</p>
  {:else if !now.hits.length}
    <p class="s-say" role="status">{t('Nichts gefunden. Versuch eine andere Sprache.')}</p>
  {:else}
    <div class="hits" role="group" aria-label="{t('Treffer')}: {title}">
      {#each now.hits as h (h.subtitleId)}
        <Row n="captions" title="{t(subLangName(h.language))} · {h.name}" sub={about(h)} aria-busy={busy === h.subtitleId} disabled={busy !== '' && busy !== h.subtitleId} onclick={() => take(h)} />
      {/each}
    </div>
  {/if}
  {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  {#snippet end()}<button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>{/snippet}
</Sheet>

<style>
  .langs {
    padding: var(--p-4) var(--p-20) var(--p-14);
  }

  .hits {
    overflow-wrap: anywhere;
  }

  .wait {
    display: grid;
    gap: var(--p-8);
    padding: var(--p-4) var(--p-20) var(--p-14);
  }

  .wait span {
    height: var(--p-44);
  }
</style>
