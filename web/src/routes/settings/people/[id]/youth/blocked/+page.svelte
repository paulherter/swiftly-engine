<script lang="ts">
  import { t } from '#lib/i18n';
  import TagList from '#lib/settings/TagList.svelte';
</script>

<TagList list="blockedTags" title={t('Gesperrte Tags')} none={t('Keine gesperrten Tags')} />
