<script lang="ts">
  import { t } from '#lib/i18n';
  import Cells from '#lib/parts/Cells.svelte';
  import { NO_LOCK, lockAfter } from '#lib/person-limits';
  import Choice from '#lib/settings/Choice.svelte';
  import { awayQualities, deviceLimits, lockChoices } from '#lib/settings/person-rules';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  $effect(() => void (place.title = t('Grenzen')));
</script>

{#if one.view.kind === 'ready'}
  {@const p = one.view.data.p}
  <Cells>
    <Choice n="stack" title={t('Geräte gleichzeitig')} level list={deviceLimits(p.maxActiveSessions)} value={p.maxActiveSessions} change={(n) => void one.set({ maxActiveSessions: n })} />
    <Choice n="globe" title={t('Qualität unterwegs')} list={awayQualities(p.remoteBitrateLimit)} value={p.remoteBitrateLimit} change={(n) => void one.set({ remoteBitrateLimit: n })} />
    <!-- an administrator is never locked out of the whole account -->
    {#if !p.isAdmin}<Choice n="lock" title={t('Nach Fehlversuchen sperren')} level list={lockChoices(p.loginAttemptsBeforeLockout)} value={lockAfter(p.loginAttemptsBeforeLockout) ?? NO_LOCK} change={(n) => void one.set({ loginAttemptsBeforeLockout: n })} />{/if}
  </Cells>
{/if}
