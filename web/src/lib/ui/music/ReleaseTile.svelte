<script lang="ts">
  import { engineUrl } from '../../api/client';
  import type { NewRelease } from '../../api/music';
  import { releaseDate, releaseType } from '../../music-rules';
  import { lang, t } from '../../i18n';
  import MusicTile from './MusicTile.svelte';

  // A new release of an artist in the library: a MusicBrainz result, not in the library yet. A tile that asks for it (Swiftly Wish) when the person may.
  let { release, canAsk, onask }: { release: NewRelease; canAsk: boolean; onask: () => void } = $props();
  const sub = $derived([releaseType(release.primaryType), releaseDate(release.releasedOn, lang)].filter(Boolean).join(' · '));
</script>

<MusicTile url={engineUrl(release.coverUrl)} name={release.title} sub={release.artist ? `${release.artist}${sub ? ' · ' + sub : ''}` : sub} disabled={!canAsk} label={canAsk ? t('Anfragen: {title}', { title: release.title }) : release.title} onclick={onask} />
