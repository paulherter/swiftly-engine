<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { KEEPS, MEDIA_LANGUAGES, SUBTITLE_MODES, keepPatch, keeps, languageChoice } from '#lib/settings-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { ownLook } from '#lib/settings/look';
  import { mine } from '#lib/settings/mine.svelte';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
  import { musicFlag } from '#lib/state/music.svelte';
  import MusicPlay from './MusicPlay.svelte';

  const languages = MEDIA_LANGUAGES.map((l): [string, string] => [l.id, t(l.label)]);
</script>

<Wait view={mine.view} again={() => void mine.again()}>
  {#snippet children(v)}
    <Cells title={t('Sprache')}>
      <Choice n="speaker" title={t('Ton')} list={languages} value={languageChoice(v.audioLanguagePreference)} change={(id) => void mine.save({ audioLanguagePreference: id || null })} />
      <Choice n="globe" title={t('Untertitel')} list={languages} value={languageChoice(v.subtitleLanguagePreference)} change={(id) => void mine.save({ subtitleLanguagePreference: id || null })} />
    </Cells>
    <Cells title={t('Untertitel')}>
      <Choice n="capO" title={t('Anzeigen')} list={SUBTITLE_MODES.map((m) => [m.id, t(m.label)])} value={v.subtitleMode} change={(subtitleMode) => void mine.save({ subtitleMode })} />
      <Cell n="aa" title={t('Aussehen')} value={ownLook(v) ? t('Eigenes') : t('Standard')} end="go" href={href('playback/subtitles')} />
    </Cells>
    <Cells title={t('Ablauf')}>
      <Choice n="check" title={t('Merken|Auswahl')} list={KEEPS.map((k) => [k.id, t(k.label)])} value={keeps(v)} change={(k) => void mine.save(keepPatch(k))} />
      <Cell n="skipO" title={t('Nächste Folge automatisch')} on={v.enableNextEpisodeAutoPlay} onclick={() => void mine.save({ enableNextEpisodeAutoPlay: !v.enableNextEpisodeAutoPlay })} />
      <Cell n="ffO" title={t('Intro überspringen')} on={v.autoSkipIntro} onclick={() => void mine.save({ autoSkipIntro: !v.autoSkipIntro })} />
    </Cells>
    {#if musicFlag.pages}<MusicPlay />{/if}
  {/snippet}
</Wait>
