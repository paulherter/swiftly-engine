<script lang="ts">
  // How much everyone may request, and where that is different for one person.
  import { onMount } from 'svelte';
  import { admin, type Person, type QuotaDefaults, type WishRights } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Face from '#lib/parts/Face.svelte';
  import { toast } from '#lib/parts/toast';
  import Choice from '#lib/settings/Choice.svelte';
  import { href } from '#lib/settings/pages';
  import { counts, spans } from '#lib/settings/quota';
  import Wait from '#lib/settings/Wait.svelte';
  import { changeWhole } from '#lib/settings/whole';
  import { MUSIC, musicLimitWord, musicHas, type MusicRightsView } from '#lib/music-rights';
  import { place } from '#lib/settings/place.svelte';
  import { RIGHTS, hasBits, limitWord } from '#lib/settings/wish';
  import { features } from '#lib/state/features.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type MusicQuota = { albums: number | null; days: number };
  /** `quota` only where Swiftly Wish takes the requests for films, `music` only where a Lidarr brings music. */
  type Data = { quota: QuotaDefaults | null; music: MusicQuota | null; people: { p: Person; word: string }[] };
  let view = $state<Load<Data>>(loading);
  async function load() {
    view = loading;
    view = await settle(async () => {
      await features.known();
      const [quota, music, all] = await Promise.all([place.wish ? admin.wishQuota() : null, features.music ? admin.musicQuota().catch(() => null) : null, admin.users()]);
      const of = async (p: Person) => (p.isAdmin ? t('Darf alles') : quota ? word(await admin.wishRights(p.id).catch(() => null)) : musicWord(await admin.musicRights(p.id).catch(() => null)));
      return { quota, music, people: await Promise.all(all.map(async (p) => ({ p, word: await of(p) }))) };
    });
  }
  onMount(() => void load());
  async function put(was: Data, part: Partial<QuotaDefaults>) {
    if (!was.quota) return;
    const quota = { ...was.quota, ...part };
    view = { kind: 'ready', data: { ...was, quota } };
    try {
      await changeWhole(admin.wishQuota, (now) => admin.wishSetQuota({ ...now, ...part }));
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function putMusic(was: Data, part: Partial<MusicQuota>) {
    if (!was.music) return;
    view = { kind: 'ready', data: { ...was, music: { ...was.music, ...part } } };
    try {
      await changeWhole(admin.musicQuota, (now) => admin.musicSetQuota({ ...now, ...part }));
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  const num = (s: string) => (s === '' ? null : Number(s));
  const word = (r: WishRights | null) => (!r ? '' : hasBits(r.perm, RIGHTS[0].mask) ? limitWord(r) : t('Aus'));
  const musicWord = (r: MusicRightsView | null) => (!r ? '' : musicHas(r.perm, MUSIC.request) ? musicLimitWord(r) : t('Aus'));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {#if d.quota}
    {@const q = d.quota}
    <Cells title={t('Für alle')}>
      <Choice n="movies" title={t('Filme')} level list={counts(q.movies)} value={String(q.movies ?? '')} change={(v) => void put(d, { movies: num(v) })} />
      <Choice n="series" title={t('Serien')} level list={counts(q.series)} value={String(q.series ?? '')} change={(v) => void put(d, { series: num(v) })} />
      <Choice n="stack" title={t('Staffeln')} level list={counts(q.seasons)} value={String(q.seasons ?? '')} change={(v) => void put(d, { seasons: num(v) })} />
      <Choice n="cal" title={t('Zeitraum')} level list={spans(q.days)} value={String(q.days)} change={(v) => void put(d, { days: Number(v) })} />
    </Cells>
    {/if}
    {#if d.music}
      {@const m = d.music}
      <Cells title={d.quota ? t('Musik für alle') : t('Für alle')}>
        <Choice n="music" title={t('Alben')} level list={counts(m.albums)} value={String(m.albums ?? '')} change={(v) => void putMusic(d, { albums: num(v) })} />
        <Choice n="cal" title={t('Zeitraum')} level list={spans(m.days)} value={String(m.days)} change={(v) => void putMusic(d, { days: Number(v) })} />
      </Cells>
    {/if}
    <Cells title={t('Pro Person')}>
      {#each d.people as { p, word } (p.id)}
        <Cell title={p.name} value={word} end={p.isAdmin ? undefined : 'go'} href={p.isAdmin ? undefined : href(`people/${p.id}/requests`)}>
          {#snippet head()}<Face name={p.name} id={p.id} picture={p.hasAvatar} size={32} />{/snippet}
        </Cell>
      {/each}
    </Cells>
  {/snippet}
</Wait>
