<script lang="ts">
  // What this person may do with requests. Every right keeps its own ring in the sheet of its row; only what was flipped is sent.
  import { onMount } from 'svelte';
  import { admin, type QuotaDefaults } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import type { SignName } from '#lib/parts/Sign.svelte';
  import { AUTO_SWITCHES } from '#lib/requests';
  import Form, { type FormField } from '#lib/settings/Form.svelte';
  import { AS_ALL, after, chosen, limitAfter, limitOf, options, twoSpans, word, type Row } from '#lib/settings/person-requests';
  import { one } from '#lib/settings/person.svelte';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { counts, spans } from '#lib/settings/quota';
  import { RIGHTS, hasBits, withBits } from '#lib/settings/wish';
  import { features } from '#lib/state/features.svelte';
  $effect(() => void (place.title = t('Anfragen')));

  /** What needs no approval from anybody, so this row is not all there is to it. */
  let forAll = $state('');
  let base = $state<{ film: QuotaDefaults | null; music: { albums: number | null; days: number } | null }>({ film: null, music: null });
  onMount(() => {
    void admin.wishAuto().then((a) => (forAll = AUTO_SWITCHES.filter((s) => a[s.id]).map((s) => t(s.label)).join(', ')), () => undefined);
    void admin.wishQuota().then((film) => (base = { ...base, film }), () => undefined);
    if (features.music) void admin.musicQuota().then((music) => (base = { ...base, music }), () => undefined);
  });
  const film = $derived(one.view.kind === 'ready' ? one.view.data.rights : null);
  const music = $derived(one.view.kind === 'ready' ? one.view.data.music : null);
  const perms = $derived({ film: film?.perm ?? null, music: music?.perm ?? null });

  let sheet = $state<Row | 'limit' | null>(null);
  const NAMES: Record<Row, string> = { allowed: t('Erlaubt'), auto: t('Automatisch freigeben'), others: t('Anfragen anderer') };
  function put(row: Row, now: string[]) {
    sheet = null;
    const next = after(row, perms, now);
    if (next.film !== undefined) void one.setRights({ perm: next.film });
    if (next.music !== undefined) void one.setMusic({ perm: next.music });
  }
  const WISH = RIGHTS.find((r) => r.id === 'autoRequest')!.mask;

  const limit = $derived(limitOf(film, music));
  const LIMITS = { all: t('Wie alle'), none: t('Kein Limit'), own: t('Eigenes') };
  const menu = (b: HTMLElement) =>
    openMenu(b, {
      title: t('Limit'),
      rows: [
        { label: LIMITS.all, on: limit === 'all', pick: () => void (film && one.setRights({ quotaInherit: true }), music && one.setMusic({ quotaInherit: true })) },
        { label: LIMITS.none, on: limit === 'none', pick: () => void (film && one.setRights({ quotaInherit: false, quotaMovies: null, quotaSeries: null, quotaSeasons: null }), music && one.setMusic({ quotaInherit: false, quotaAlbums: null })) },
        { label: t('Eigenes …'), on: limit === 'own', pick: () => void (sheet = 'limit') }
      ]
    });
  const fields = $derived.by((): FormField[] => {
    const many = (key: string, label: string, saved: number | null | undefined, follows: boolean): FormField => ({ key, label, list: [[AS_ALL, t('Wie alle')], ...counts(follows ? null : (saved ?? null))], value: follows ? AS_ALL : String(saved ?? '') });
    const days = film && !film.quotaInherit ? film.quotaDays : music && !music.quotaInherit ? music.quotaDays : (base.film?.days ?? base.music?.days ?? 7);
    return [
      ...(film ? [many('movies', t('Filme'), film.quotaMovies, film.quotaInherit), many('series', t('Serien'), film.quotaSeries, film.quotaInherit), many('seasons', t('Staffeln'), film.quotaSeasons, film.quotaInherit)] : []),
      ...(music ? [many('albums', t('Alben'), music.quotaAlbums, music.quotaInherit)] : []),
      { key: 'days', label: t('Zeitraum'), list: spans(days || 7), value: String(days || 7) },
      ...(music && twoSpans(film, music) ? [{ key: 'musicDays', label: t('Zeitraum für Musik'), list: spans(music.quotaDays), value: String(music.quotaDays) }] : [])
    ];
  });
  async function save(v: Record<string, string>) {
    const next = limitAfter(v, film, music, base);
    if (next.film && !(await one.setRights(next.film))) return t('Das hat nicht geklappt');
    if (next.music && !(await one.setMusic(next.music))) return t('Das hat nicht geklappt');
  }
</script>

{#snippet row(id: Row, n: SignName)}
  {@const all = options(id, perms)}
  {@const sub = id === 'auto' && forAll ? t('Für alle schon an: {what}', { what: forAll }) : undefined}
  {#if all.length === 1}{@const on = chosen(id, perms).length > 0}<Cell {n} title={NAMES[id]} {sub} {on} onclick={() => put(id, on ? [] : [all[0]![0]])} />
  {:else}<Cell {n} title={NAMES[id]} {sub} value={word(id, perms)} end="go" onclick={() => (sheet = id)} />{/if}
{/snippet}

{#if film || music}
  <Cells>
    {@render row('allowed', 'requests')}
    {@render row('auto', 'check')}
    {#if film && features.on('wish-overrides')}{@const on = hasBits(film.perm, WISH)}<Cell n="bookmarkO" title={t('Von der Merkliste anfragen')} {on} onclick={() => void one.setRights({ perm: withBits(film.perm, WISH, !on) })} />{/if}
    {#if film && features.deleteRequests}{@const on = film.askDelete !== false}<Cell n="trash" title={t('Löschen anfragen')} {on} onclick={() => void one.setRights({ askDelete: !on })} />{/if}
    {@render row('others', 'eye')}
    <Cell n="gauge" title={t('Limit')} value={LIMITS[limit]} end="menu" onclick={(e) => menu(e.currentTarget)} />
  </Cells>
{/if}
{#if sheet === 'limit'}<Form title={t('Eigenes Limit')} ok={t('Speichern')} {fields} {save} close={() => (sheet = null)} />
{:else if sheet}{@const id = sheet}<PickSheet title={NAMES[id]} list={options(id, perms)} chosen={chosen(id, perms)} done={(now) => put(id, now)} />{/if}
