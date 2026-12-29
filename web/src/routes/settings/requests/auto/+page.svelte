<script lang="ts">
  // Which requests go to Radarr and Sonarr without waiting for anyone: one choice for everybody.
  import { onMount } from 'svelte';
  import { admin, type AutoApprove, type WishRights } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { AUTO_SWITCHES } from '#lib/requests';
  import Wait from '#lib/settings/Wait.svelte';
  import { changeWhole } from '#lib/settings/whole';
  import { AUTO_BITS, hasBits, withBits } from '#lib/settings/wish';
  import { loading, settle, type Load } from '#lib/state/load';

  let view = $state<Load<AutoApprove>>(loading);
  async function load() {
    view = loading;
    view = await settle(() => admin.wishAuto());
  }
  /** The rights somebody without own ones has. From Seerr they may come with the approval in them; only then there is a switch for it. */
  let base = $state<WishRights | null>(null);
  onMount(() => {
    void load();
    void admin.wishRights().then((r) => hasBits(r.perm, AUTO_BITS) && (base = r), () => undefined);
  });
  async function flipNew(was: WishRights) {
    const on = !hasBits(was.perm, AUTO_BITS);
    base = { ...was, perm: withBits(was.perm, AUTO_BITS, on) };
    try {
      await changeWhole(() => admin.wishRights(), (now) => {
        const perm = withBits(now.perm, AUTO_BITS, on);
        return admin.wishSetRights(undefined, now.quotaInherit ? { perm, quotaInherit: true } : { perm, quotaInherit: false, quotaMovies: now.quotaMovies, quotaSeries: now.quotaSeries, quotaSeasons: now.quotaSeasons, quotaDays: now.quotaDays });
      });
    } catch {
      base = was;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
  async function flip(was: AutoApprove, id: keyof AutoApprove) {
    const next = { ...was, [id]: !was[id] };
    view = { kind: 'ready', data: next };
    try {
      await changeWhole(admin.wishAuto, (now) => admin.wishSetAuto({ ...now, [id]: next[id] }));
    } catch {
      view = { kind: 'ready', data: was };
      toast(t('Das hat nicht geklappt'), 'warn');
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(v)}
    <Cells title={t('Für alle')} foot={t('Gilt für alle, auch für Leute, die du später einlädst. Schaltest du es aus, behalten es nur die, denen du es einzeln erlaubt hast.')}>
      {#each AUTO_SWITCHES as s (s.id)}<Cell n={s.id.startsWith('movie') ? 'movies' : 'series'} title={t(s.label)} on={v[s.id]} onclick={() => void flip(v, s.id)} />{/each}
    </Cells>
    {#if base}
      {@const b = base}
      <Cells foot={t('Gilt für alle, bei denen du keine eigenen Rechte eingestellt hast. Das kam aus Seerr mit.')}>
        <Cell n="people" title={t('Neue Leute')} on={hasBits(b.perm, AUTO_BITS)} onclick={() => void flipNew(b)} />
      </Cells>
    {/if}
  {/snippet}
</Wait>
