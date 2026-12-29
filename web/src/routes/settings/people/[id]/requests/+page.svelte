<script lang="ts">
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import type { SignName } from '#lib/parts/Sign.svelte';
  import { onMount } from 'svelte';
  import { admin, type WishRights } from '#lib/api/admin';
  import Form from '#lib/settings/Form.svelte';
  import { counts, spans } from '#lib/settings/quota';
  import { one } from '#lib/settings/person.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { RIGHTS, hasBits, limitWord, noLimit, withBits } from '#lib/settings/wish';
  import { MUSIC, musicHas, musicLimitWord, musicWith, type MusicRightsView } from '#lib/music-rights';
  import { AUTO_SWITCHES } from '#lib/requests';
  import { features } from '#lib/state/features.svelte';
  $effect(() => void (place.title = t('Anfragen')));

  let own = $state(false);
  let ownMusic = $state(false);
  /** What needs no approval from anybody, so this switch is not all there is to it. */
  let forAll = $state('');
  onMount(() => void admin.wishAuto().then((a) => (forAll = AUTO_SWITCHES.filter((s) => a[s.id]).map((s) => t(s.label)).join(', ')), () => undefined));
  type Right = (typeof RIGHTS)[number];
  const right = (id: Right['id']) => RIGHTS.find((r) => r.id === id) as Right;
  const menu = (b: HTMLElement, r: WishRights) =>
    openMenu(b, {
      title: t('Limit'),
      rows: [
        { label: t('Wie alle'), on: r.quotaInherit, pick: () => void one.setRights({ quotaInherit: true }) },
        { label: t('Kein Limit'), on: !r.quotaInherit && noLimit(r), pick: () => void one.setRights({ quotaInherit: false, quotaMovies: null, quotaSeries: null, quotaSeasons: null }) },
        { label: t('Eigenes …'), on: !r.quotaInherit && !noLimit(r), pick: () => void (own = true) }
      ]
    });
  const num = (s: string) => (s === '' ? null : Number(s));
  const musicMenu = (b: HTMLElement, r: MusicRightsView) =>
    openMenu(b, {
      title: t('Limit'),
      rows: [
        { label: t('Wie alle'), on: r.quotaInherit, pick: () => void one.setMusic({ quotaInherit: true }) },
        { label: t('Kein Limit'), on: !r.quotaInherit && r.quotaAlbums == null, pick: () => void one.setMusic({ quotaInherit: false, quotaAlbums: null }) },
        { label: t('Eigenes …'), on: !r.quotaInherit && r.quotaAlbums != null, pick: () => void (ownMusic = true) }
      ]
    });
  async function saveMusic(v: Record<string, string>) {
    if (!(await one.setMusic({ quotaInherit: false, quotaAlbums: num(v.albums), quotaDays: Number(v.days) }))) return t('Das hat nicht geklappt');
  }
  async function save(v: Record<string, string>) {
    if (!(await one.setRights({ quotaInherit: false, quotaMovies: num(v.movies), quotaSeries: num(v.series), quotaSeasons: num(v.seasons), quotaDays: Number(v.days) }))) return t('Das hat nicht geklappt');
  }
</script>

{#if one.view.kind === 'ready' && one.view.data.rights}
  {@const r = one.view.data.rights}
  {#snippet flag(id: Right['id'], n: SignName)}
    {@const x = right(id)}
    {@const on = hasBits(r.perm, x.mask)}
    <Cell {n} title={t(x.label)} sub={id === 'autoApprove' && forAll ? t('Für alle schon an: {what}', { what: forAll }) : undefined} {on} onclick={() => void one.setRights({ perm: withBits(r.perm, x.mask, !on) })} />
  {/snippet}
  <Cells title={one.view.data.music ? t('Filme und Serien') : undefined}>
    {@render flag('request', 'requests')}
    {@render flag('request4k', 'requests')}
    {@render flag('autoApprove', 'check')}
    {#if features.on('wish-overrides')}{@render flag('autoRequest', 'bookmarkO')}{/if}
    {@render flag('view', 'eye')}
    {@render flag('manage', 'sliders')}
  </Cells>
  <Cells><Cell n="gauge" title={t('Limit')} value={limitWord(r)} end="menu" onclick={(e) => menu(e.currentTarget, r)} /></Cells>
  {#if own}
    <Form
      title={t('Eigenes Limit')}
      ok={t('Speichern')}
      fields={[
        { key: 'movies', label: t('Filme'), list: counts(r.quotaMovies), value: r.quotaInherit ? '5' : String(r.quotaMovies ?? '') },
        { key: 'series', label: t('Serien'), list: counts(r.quotaSeries), value: r.quotaInherit ? '3' : String(r.quotaSeries ?? '') },
        { key: 'seasons', label: t('Staffeln'), list: counts(r.quotaSeasons), value: r.quotaInherit ? '10' : String(r.quotaSeasons ?? '') },
        { key: 'days', label: t('Zeitraum'), list: spans(r.quotaDays), value: String(r.quotaDays || 7) }
      ]}
      {save}
      close={() => (own = false)}
    />
  {/if}
{/if}
{#if one.view.kind === 'ready' && one.view.data.music}
  {@const m = one.view.data.music}
  {#snippet flagMusic(bit: number, n: SignName, title: string)}
    {@const on = musicHas(m.perm, bit)}
    <Cell {n} {title} {on} onclick={() => void one.setMusic({ perm: musicWith(m.perm, bit, !on) })} />
  {/snippet}
  <Cells title={t('Musik')}>
    {@render flagMusic(MUSIC.request, 'music', t('Musik anfragen'))}
    {@render flagMusic(MUSIC.autoApprove, 'check', t('Automatisch freigeben'))}
    {@render flagMusic(MUSIC.view, 'eye', t('Anfragen anderer sehen'))}
    {@render flagMusic(MUSIC.manage, 'sliders', t('Anfragen verwalten'))}
  </Cells>
  <Cells><Cell n="gauge" title={t('Limit')} value={musicLimitWord(m)} end="menu" onclick={(e) => musicMenu(e.currentTarget, m)} /></Cells>
  {#if ownMusic}
    <Form
      title={t('Eigenes Limit')}
      ok={t('Speichern')}
      fields={[
        { key: 'albums', label: t('Alben'), list: counts(m.quotaAlbums), value: m.quotaInherit ? '5' : String(m.quotaAlbums ?? '') },
        { key: 'days', label: t('Zeitraum'), list: spans(m.quotaDays), value: String(m.quotaDays || 7) }
      ]}
      save={saveMusic}
      close={() => (ownMusic = false)}
    />
  {/if}
{/if}
