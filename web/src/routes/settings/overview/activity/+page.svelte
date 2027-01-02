<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type ActivityEntry } from '#lib/api/admin';
  import { activitySign } from '#lib/admin-labels';
  import { count } from '#lib/format';
  import { lang, t } from '#lib/i18n';
  import { noticeAge } from '#lib/notices';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { activityLine } from '#lib/settings/activity-line';
  import Wait from '#lib/settings/Wait.svelte';
  import More from '#lib/ui/music/More.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  type Data = { entries: ActivityEntry[]; total: number; next: string | null };
  let view = $state<Load<Data>>(loading);
  let names = $state<Record<string, string>>({});
  let busy = $state(false);
  /** a part did not come: the next try is a press */
  let stuck = $state(false);

  async function load() {
    view = loading;
    view = await settle(() => admin.activity().then((r) => ({ entries: r.entries, total: r.total, next: r.nextCursor ?? null })));
    // Names of the people are a nicety: without them a line simply shows no person.
    void admin.users().then((u) => (names = Object.fromEntries(u.map((p) => [p.id, p.name]))), () => undefined);
  }
  onMount(() => void load());

  async function more(d: Data) {
    if (!d.next || busy) return;
    busy = true;
    stuck = false;
    try {
      const r = await admin.activity(d.next);
      const seen = new Set(d.entries.map((e) => e.id));
      view = { kind: 'ready', data: { entries: [...d.entries, ...r.entries.filter((e) => !seen.has(e.id))], total: r.total, next: r.nextCursor ?? null } };
    } catch {
      stuck = true;
      toast(t('Das hat nicht geklappt'), 'warn');
    }
    busy = false;
  }
  const absolute = new Intl.DateTimeFormat(lang, { dateStyle: 'medium', timeStyle: 'short', hourCycle: 'h23' });
  const now = Date.now();
  const when = (ms: number) => (now - ms < 7 * 86_400_000 ? noticeAge(ms, now, t, lang) : absolute.format(ms));
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    <Cells foot={d.entries.length ? `${t('{shown} von {total}', { shown: count(d.entries.length), total: count(d.total) })} · ${t('die letzten 90 Tage')}` : undefined}>
      {#each d.entries as e (e.id)}
        {@const line = activityLine(e, names)}
        <Cell n={activitySign(e)} title={line.title} sub={[line.sub, when(e.at)].filter(Boolean).join(' · ')} />
      {:else}<Cell tone="nix" title={t('Noch nichts passiert')} />{/each}
    </Cells>
    {#if d.next}{#if stuck}<Cells><Cell n="hist" title={t('Mehr laden')} disabled={busy} onclick={() => void more(d)} /></Cells>{:else}<More more={() => void more(d)} at={d.entries.length} />{/if}{/if}
  {/snippet}
</Wait>
