<script lang="ts">
  import type { MediaFile } from '../api/types';
  import { fileRows } from '../extras-rules';
  import { t } from '../i18n';

  // What the chosen file is: container, picture, sound, subtitles.
  let { file }: { file: MediaFile } = $props();
</script>

<section class="file">
  <h2>{t('Datei')}</h2>
  <dl>{#each fileRows(file) as [k, v] (k)}<div><dt>{k}</dt><dd>{v}</dd></div>{/each}</dl>
</section>

<style>
  .file {
    margin-top: var(--p-36);
    font-size: var(--p-13);
    line-height: var(--p-16);
  }

  h2 {
    margin: 0 0 var(--p-12);
    font-size: var(--p-20);
    font-weight: 600;
    line-height: var(--p-24);
    letter-spacing: -0.06px;
  }

  dl {
    margin: 0;
    border-bottom: 1px solid var(--color-line-hair);
  }

  div {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--p-12);
    min-height: var(--p-37);
    border-top: 1px solid var(--color-line-hair);
    color: var(--color-text-secondary);
  }

  dd {
    margin: 0;
    color: var(--color-text-primary);
    text-align: right;
    overflow-wrap: anywhere;
  }
</style>
