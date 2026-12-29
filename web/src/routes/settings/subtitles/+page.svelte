<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { MEDIA_LANGUAGES, SUBTITLE_MODES, languageChoice } from '#lib/settings-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import { ownLook } from '#lib/settings/look';
  import { mine } from '#lib/settings/mine.svelte';
  import { href } from '#lib/settings/pages';
  import Wait from '#lib/settings/Wait.svelte';
</script>

<Wait view={mine.view} again={() => void mine.again()}>
  {#snippet children(v)}
    <Cells>
      <Choice n="capO" title={t('Anzeigen')} list={SUBTITLE_MODES.map((m) => [m.id, t(m.label)])} value={v.subtitleMode} change={(subtitleMode) => void mine.save({ subtitleMode })} />
      <Choice n="globe" title={t('Sprache')} list={MEDIA_LANGUAGES.map((l) => [l.id, t(l.label)])} value={languageChoice(v.subtitleLanguagePreference)} change={(id) => void mine.save({ subtitleLanguagePreference: id || null })} />
      <Cell n="check" title={t('Untertitel-Wahl merken')} on={v.rememberSubtitleSelections} onclick={() => void mine.save({ rememberSubtitleSelections: !v.rememberSubtitleSelections })} />
    </Cells>
    <Cells><Cell n="aa" title={t('Aussehen')} value={ownLook(v) ? t('Eigenes') : t('Standard')} end="go" href={href('subtitles/look')} /></Cells>
  {/snippet}
</Wait>
