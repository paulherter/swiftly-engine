<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { MetadataChoice } from '#lib/api/import';
  import Btn from '#lib/parts/Btn.svelte';
  import Row from '#lib/parts/Row.svelte';
  import { openMenu } from '#lib/parts/menu';
  import { t } from '#lib/i18n';
  import { choices, COUNTRIES, LANGUAGES, defaultLocale } from './wizard';

  let { done, taken }: { done: () => void; taken: MetadataChoice | null } = $props();
  // svelte-ignore state_referenced_locally -- the step is made anew each time it is shown
  let first = $state<MetadataChoice>(taken ?? defaultLocale(navigator.language));
  let language = $state<string>(first.language);
  let country = $state<string>(first.country);
  // What the server uses already wins over the browser: the move may have brought it before a reload.
  let asking = $state(true);
  onMount(() => {
    void v1.metadata().then((m) => {
      if (!m.chosen) return;
      first = { language: m.language, country: m.country };
      ({ language, country } = first);
    }, () => {}).finally(() => (asking = false));
  });
  type Save = { kind: 'idle' } | { kind: 'saving' } | { kind: 'failed'; message: string };
  let save = $state<Save>({ kind: 'idle' });
  // Language and country names come from the browser, in the person's own language.
  const lang = new Intl.DisplayNames([navigator.language], { type: 'language' });
  const land = new Intl.DisplayNames([navigator.language], { type: 'region' });
  const landName = (c: string) => (c ? (land.of(c) ?? c) : '–');

  const pickLanguage = (b: HTMLElement) =>
    openMenu(b, { title: t('Sprache'), rows: choices(LANGUAGES, first.language).map((l) => ({ label: lang.of(l) ?? l, on: l === language, pick: () => (language = l) })) });
  const pickCountry = (b: HTMLElement) =>
    openMenu(b, { title: t('Land'), rows: choices(COUNTRIES, first.country).map((c) => ({ label: landName(c), on: c === country, pick: () => (country = c) })) });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (save.kind === 'saving' || asking) return;
    save = { kind: 'saving' };
    try {
      await v1.saveMetadata({ language, country });
      done();
    } catch (err) {
      save = { kind: 'failed', message: err instanceof ApiError && err.kind === 'offline' ? t('Keine Verbindung. Versuch es gleich noch mal.') : t('Das Speichern hat nicht geklappt. Versuch es gleich noch mal.') };
    }
  }
</script>

<form class="gate-form" onsubmit={submit}>
  <div class="s-group s-c">
    <Row kind="choice" title={t('Sprache')} value={asking ? '' : (lang.of(language) ?? language)} disabled={asking} aria-haspopup="menu" aria-expanded="false" onclick={(e) => pickLanguage(e.currentTarget)} />
    <Row kind="choice" title={t('Land')} value={asking ? '' : landName(country)} disabled={asking} aria-haspopup="menu" aria-expanded="false" onclick={(e) => pickCountry(e.currentTarget)} />
  </div>
  {#if save.kind === 'failed'}<p class="s-err" role="alert">{save.message}</p>{/if}
  <Btn type="submit" class="s-send" busy={save.kind === 'saving'} disabled={asking}>{t('Weiter')}</Btn>
</form>
