<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Choice from '#lib/settings/Choice.svelte';
  import { href } from '#lib/settings/pages';
  import { ageChoices } from '#lib/settings/person-rules';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { unratedGroups } from '#lib/settings/unrated';
  $effect(() => void (place.title = t('Jugendschutz')));

  // A first age limit also hides titles without one: the page shows what the server made of it.
  async function age(a: string) {
    if (await one.set({ parentalRating: a }, { parentalRating: a || null })) void one.again();
  }
</script>

{#if one.view.kind === 'ready'}
  {@const p = one.view.data.p}
  {@const to = (s: string) => href(`people/${p.id}/youth/${s}`)}
  {@const groups = unratedGroups()}
  {@const hidden = groups.filter(([id]) => (p.blockUnratedItems ?? []).includes(id)).length}
  <Cells title={t('Alter')}>
    <Choice n="users2" title={t('Altersgrenze')} list={ageChoices(p.parentalRating)} value={p.parentalRating ?? ''} change={(a) => void age(a)} />
    <Cell n="eyeOff" title={t('Ohne Altersangabe ausblenden')} value={hidden ? t('{shown} von {total}', { shown: hidden, total: groups.length }) : t('Aus')} end="go" href={to('unrated')} />
  </Cells>
  <Cells title={t('Tags')}>
    <Cell n="block" title={t('Gesperrte Tags')} value={p.blockedTags.length ? String(p.blockedTags.length) : t('Keine')} end="go" href={to('blocked')} />
    <Cell n="tag" title={t('Nur diese Tags')} value={p.allowedTags.length ? String(p.allowedTags.length) : t('Alle')} end="go" href={to('only')} />
  </Cells>
  <Cells>
    <Cell n="clock" title={t('Zeiten')} value={p.accessSchedules.length === 0 ? t('Jederzeit') : p.accessSchedules.length === 1 ? t('1 Zeit') : t('{n} Zeiten', { n: p.accessSchedules.length })} end="go" href={to('times')} />
  </Cells>
{/if}
