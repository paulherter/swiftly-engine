<script lang="ts">
  import { resolve } from '$app/paths';
  import { t } from '#lib/i18n';
  import Btn from '#lib/parts/Btn.svelte';
  import State from '#lib/parts/State.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';
  import { session } from '#lib/state/session.svelte';

  // Nobody can ask for anything here, or this person may not. An administrator gets the way to the switch, everybody else who can help.
  const admin = $derived(session.user?.isAdmin === true);
  const barred = $derived(requestsFlag.ready && requestsFlag.enabled);
</script>

{#snippet go()}<Btn compact n="gear" href={resolve('/settings/requests')}>{t('Anfragen einrichten')}</Btn>{/snippet}
<State
  n="requests"
  title={barred ? t('Du darfst nichts anfragen') : t('Anfragen sind aus')}
  text={admin ? undefined : barred ? t('Ein Administrator kann es dir erlauben.') : t('Ein Administrator kann sie einschalten.')}
  ways={admin && !barred ? go : undefined}
/>
