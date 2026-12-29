<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { MEDIA_LANGUAGES, languageChoice } from '#lib/settings-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { mine } from '#lib/settings/mine.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { features } from '#lib/state/features.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import { toast } from '#lib/parts/toast';
  import { loading, settle, type Load } from '#lib/state/load';
  import { admin, type ResumeFrom } from '#lib/api/admin';
  import { session } from '#lib/state/session.svelte';
  import MusicPlay from './MusicPlay.svelte';
  import Scrobbling from './Scrobbling.svelte';

  // For everybody on this server, so only an administrator sees it.
  let begun = $state.raw<Load<ResumeFrom>>(loading);
  $effect(() => {
    if (session.user?.isAdmin) void settle(() => admin.resumeFrom()).then((v) => (begun = v));
  });
  const WORDS: Record<string, string> = { '30s': t('30 Sekunden'), '60s': t('1 Minute'), '120s': t('2 Minuten') };
  const word = (v: string) => WORDS[v] ?? t('{n} %', { n: parseInt(v, 10) });
  async function choose(from: string) {
    const was = begun;
    if (was.kind !== 'ready') return;
    begun = { kind: 'ready', data: { ...was.data, from } };
    try {
      begun = { kind: 'ready', data: await admin.setResumeFrom(from) };
    } catch {
      begun = was;
      void toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait view={mine.view} again={() => void mine.again()}>
  {#snippet children(v)}
    <Cells title={t('Ton')}>
      <Choice n="speaker" title={t('Sprache')} list={MEDIA_LANGUAGES.map((l) => [l.id, t(l.label)])} value={languageChoice(v.audioLanguagePreference)} change={(id) => void mine.save({ audioLanguagePreference: id || null })} />
      <Cell n="check" title={t('Ton-Wahl merken')} on={v.rememberAudioSelections} onclick={() => void mine.save({ rememberAudioSelections: !v.rememberAudioSelections })} />
    </Cells>
    <Cells title={t('Ablauf')}>
      <Cell n="skipO" title={t('Nächste Folge automatisch')} on={v.enableNextEpisodeAutoPlay} onclick={() => void mine.save({ enableNextEpisodeAutoPlay: !v.enableNextEpisodeAutoPlay })} />
      <!-- its place is taken at once: nothing moves when the value comes -->
      {#if session.user?.isAdmin}<Choice n="playO" title={t('In Weiterschauen ab')} list={begun.kind === 'ready' ? begun.data.choices.map((v): [string, string] => [v, word(v)]) : []} value={begun.kind === 'ready' ? begun.data.from : ''} disabled={begun.kind !== 'ready'} change={(v) => void choose(v)} />{/if}
      <Cell n="ffO" title={t('Intro überspringen')} on={v.autoSkipIntro} onclick={() => void mine.save({ autoSkipIntro: !v.autoSkipIntro })} />
    </Cells>
    {#if musicFlag.pages}<MusicPlay />{/if}
    {#if features.on('scrobbling')}<Scrobbling />{/if}
  {/snippet}
</Wait>
