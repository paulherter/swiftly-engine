<script lang="ts">
  import { music } from '../../state/music-player.svelte';
  import { t } from '../../i18n';
  // The running mark of what plays; it stands still while the music does.
</script>

<span class="s-waves" class:s-still={!music.playing} role="img" aria-label={t('Läuft gerade')}><i></i><i></i><i></i><i></i><i></i></span>
