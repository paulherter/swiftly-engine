<script lang="ts">
  // What goes without a yes, how much everyone may request, and where that is different for one person.
  import { onMount } from 'svelte';
  import { admin, type AutoApprove, type Person, type QuotaDefaults, type WishRights } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Face from '#lib/parts/Face.svelte';
  import { toast } from '#lib/parts/toast';
  import { AUTO_SWITCHES } from '#lib/requests';
  import Choice from '#lib/settings/Choice.svelte';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { counts, spans } from '#lib/settings/quota';
  import Wait from '#lib/settings/Wait.svelte';
  import { changeWhole } from '#lib/settings/whole';
  import { MUSIC, musicLimitWord, musicHas, type MusicRightsView } from '#lib/music-rights';
  import { place } from '#lib/settings/place.svelte';
  import { AUTO_BITS, RIGHTS, autoChoices, autoChosen, autoWord, hasBits, limitWord, withBits } from '#lib/settings/wish';
  import { features } from '#lib/state/features.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type MusicQuota = { albums: number | null; days: number };
  /** `quota` only where Swiftly Wish takes the requests for films, `music` only where a Lidarr brings music. */
  type Data = { auto: AutoApprove | null; /** new people get it too; null = nothing of the kind came from Seerr */ fresh: boolean | null; quota: QuotaDefaults | null; music: MusicQuota | null; people: { p: Person; word: string }[] };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      await features.known();
      const [auto, base, quota, music, all] = await Promise.all([place.wish ? admin.wishAuto() : null, place.wish ? admin.wishRights().catch(() => null) : null, place.wish ? admin.wishQuota() : null, features.music ? admin.musicQuota().catch(() => null) : null, admin.users()]);
      const of = async (p: Person) => (p.isAdmin ? t('Darf alles') : quota ? word(await admin.wishRights(p.id).catch(() => null)) : musicWord(await admin.musicRights(p.id).catch(() => null)));
      return { auto, fresh: base && hasBits(base.perm, AUTO_BITS) ? true : null, quota, music, people: await Promise.all(all.map(async (p) => ({ p, word: await of(p) }))) };
    });
  }
  onMount(() => void load());
  /** It shows at once and goes back when the server refuses. */
  async function show(was: Data, next: Data, send: () => Promise<unknown>) {
    view = { kind: 'ready', data: next };
    try {
      await send();
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const put = (was: Data, film: Partial<QuotaDefaults>, music: Partial<MusicQuota> = {}) =>
    show(was, { ...was, quota: was.quota && { ...was.quota, ...film }, music: was.music && { ...was.music, ...music } }, async () => {
      if (Object.keys(film).length) await changeWhole(admin.wishQuota, (now) => admin.wishSetQuota({ ...now, ...film }));
      if (Object.keys(music).length) await changeWhole(admin.musicQuota, (now) => admin.musicSetQuota({ ...now, ...music }));
    });
  let sheet = $state(false);
  async function approve(was: Data, before: string[], now: string[]) {
    const other = (id: string) => before.includes(id) !== now.includes(id);
    const flips = AUTO_SWITCHES.filter((s) => other(s.id)).map((s): [keyof AutoApprove, boolean] => [s.id, now.includes(s.id)]);
    if (!was.auto || (!flips.length && !other('fresh'))) return;
    const part = Object.fromEntries(flips) as Partial<AutoApprove>;
    await show(was, { ...was, auto: { ...was.auto, ...part }, fresh: was.fresh === null ? null : now.includes('fresh') }, async () => {
      if (flips.length) await changeWhole(admin.wishAuto, (a) => admin.wishSetAuto({ ...a, ...part }));
      if (other('fresh')) {
        await changeWhole(() => admin.wishRights(), (r) => {
          const perm = withBits(r.perm, AUTO_BITS, now.includes('fresh'));
          return admin.wishSetRights(undefined, r.quotaInherit ? { perm, quotaInherit: true } : { perm, quotaInherit: false, quotaMovies: r.quotaMovies, quotaSeries: r.quotaSeries, quotaSeasons: r.quotaSeasons, quotaDays: r.quotaDays });
        });
      }
    });
  }
  const num = (s: string) => (s === '' ? null : Number(s));
  const word = (r: WishRights | null) => (!r ? '' : hasBits(r.perm, RIGHTS[0].mask) ? limitWord(r) : t('Aus'));
  const musicWord = (r: MusicRightsView | null) => (!r ? '' : musicHas(r.perm, MUSIC.request) ? musicLimitWord(r) : t('Aus'));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {@const q = d.quota}
    {@const m = d.music}
    {@const two = !!q && !!m && q.days !== m.days}
    <Cells title={t('Für alle')}>
      {#if d.auto}<Cell n="check" title={t('Automatisch freigeben')} value={autoWord(d.auto, d.fresh === true)} end="menu" onclick={() => (sheet = true)} />{/if}
      {#if q}
        <Choice n="movies" title={t('Filme')} level list={counts(q.movies)} value={String(q.movies ?? '')} change={(v) => void put(d, { movies: num(v) })} />
        <Choice n="series" title={t('Serien')} level list={counts(q.series)} value={String(q.series ?? '')} change={(v) => void put(d, { series: num(v) })} />
        <Choice n="stack" title={t('Staffeln')} level list={counts(q.seasons)} value={String(q.seasons ?? '')} change={(v) => void put(d, { seasons: num(v) })} />
      {/if}
      {#if m}<Choice n="music" title={t('Alben')} level list={counts(m.albums)} value={String(m.albums ?? '')} change={(v) => void put(d, {}, { albums: num(v) })} />{/if}
      <!-- one span for both; two that differ from before stay two -->
      <Choice n="cal" title={t('Zeitraum')} level list={spans((q ?? m)?.days ?? 7)} value={String((q ?? m)?.days ?? 7)} change={(v) => void put(d, q ? { days: Number(v) } : {}, two || !m ? {} : { days: Number(v) })} />
      {#if m && two}<Choice n="cal" title={t('Zeitraum für Musik')} level list={spans(m.days)} value={String(m.days)} change={(v) => void put(d, {}, { days: Number(v) })} />{/if}
    </Cells>
    {#if sheet && d.auto}{@const now = autoChosen(d.auto, d.fresh === true)}<PickSheet title={t('Automatisch freigeben')} list={autoChoices(d.fresh !== null)} chosen={now} done={(v) => ((sheet = false), void approve(d, now, v))} />{/if}
    <Cells title={t('Pro Person')}>
      {#each d.people as { p, word } (p.id)}
        <Cell title={p.name} value={word} end={p.isAdmin ? undefined : 'go'} href={p.isAdmin ? undefined : href(`people/${p.id}/requests`)}>
          {#snippet head()}<Face name={p.name} id={p.id} picture={p.hasAvatar} size={32} />{/snippet}
        </Cell>
      {/each}
    </Cells>
  {/snippet}
</Wait>
