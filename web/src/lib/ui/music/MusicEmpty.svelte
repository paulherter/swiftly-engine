<script lang="ts">
  import Icon from '#lib/ui/Icon.svelte';
  import { resolve } from '$app/paths';
  import { session } from '../../state/session.svelte';
  import { t } from '../../i18n';

  // "Noch keine Musik": the owner can add a folder, everybody else is told who can.
  let { why = 'library' }: { why?: 'library' | 'none' } = $props();
  const admin = $derived(session.user?.isAdmin === true);
</script>

<div class="state">
  <Icon lucide="music" role="hero" />
  <h1>{why === 'none' ? t('Keine Musik für dich') : t('Noch keine Musik')}</h1>
  {#if admin}
    <p>{t('Zeig Swiftly den Ordner mit deiner Musik. Künstler, Alben und Cover holt Swiftly selbst.')}</p>
    <a class="prim" href={resolve('/settings/libraries')}><Icon lucide="folder-plus" role="control" />{t('Musikordner hinzufügen')}</a>
  {:else}
    <p>{why === 'none' ? t('Für dein Konto ist hier nichts freigegeben. Frag den Admin des Servers.') : t('Auf diesem Server liegt noch keine Musik. Der Admin kann in den Einstellungen einen Musikordner hinzufügen.')}</p>
    <a class="prim" href={resolve('/')}>{t('Zurück zu Start')}</a>
  {/if}
</div>
