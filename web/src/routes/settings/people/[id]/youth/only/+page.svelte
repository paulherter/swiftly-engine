<script lang="ts">
  import { t } from '#lib/i18n';
  import TagList from '#lib/settings/TagList.svelte';
</script>

<TagList list="allowedTags" title={t('Nur diese Tags')} none={t('Alle Tags erlaubt')} />
