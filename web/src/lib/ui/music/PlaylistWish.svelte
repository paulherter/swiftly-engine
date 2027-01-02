<script lang="ts">
  import { onMount } from 'svelte';
  import { resolve } from '$app/paths';
  import { v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { MissingSong, RequestGroup } from '../../api/playlists';
  import { t } from '../../i18n';
  import Sheet from '../../parts/Sheet.svelte';
  import { toast } from '../../parts/toast';
  import { groupWord, missingWord, sureToCancel } from '../../song-file';
  import { session } from '../../state/session.svelte';
  import '../wish.css';
  import Cover from './Cover.svelte';

  // Playlists whose missing songs were asked for at once: one line each, above the single requests. Shows nothing while there is none.
  let groups = $state.raw<RequestGroup[]>([]);
  let busy = $state('');
  let opened = $state.raw<{ name: string; songs: Omit<MissingSong, 'before'>[] }>();
  const look = async () => { try { groups = await v1.requestGroups(); } catch { /* the line stays as it was */ } };
  onMount(() => {
    void look();
    const timer = setInterval(() => { if (!document.hidden && groups.some((g) => g.state === 'pending' || g.waiting + g.coming > 0)) void look(); }, 15_000);
    return () => clearInterval(timer);
  });
  async function run(g: RequestGroup, what: () => Promise<unknown>) {
    if (busy) return;
    busy = g.id;
    try {
      await what();
      await look();
    } catch (e) {
      void toast(errorText(e), 'warn');
      await look();
    } finally {
      busy = '';
    }
  }
  const cancel = async (g: RequestGroup) => { if (await sureToCancel(g)) await run(g, () => v1.cancelGroup(g.id)); };
  const songs = (g: RequestGroup) => run(g, async () => (opened = { name: g.name, songs: (await v1.requestGroup(g.id)).songs.filter((s) => s.state === 'notFound' || s.state === 'failed') }));
  const over = (g: RequestGroup) => g.waiting + g.coming === 0;
  // Who decides sees how many songs the yes is for.
  const asked = (g: RequestGroup) => (g.mayDecide && g.undecided) || g.total;
</script>

{#if groups.length}
  <section class="wsec content">
    <h2>{t('Playlists')}</h2>
    <ul class="wlist">
      {#each groups as g (g.id)}
        {@const st = groupWord(g)}
        {@const to = g.playlistId ? resolve('/music/playlist/[id]', { id: g.playlistId }) : undefined}
        {@const none = g.notFound + g.failed}
        <li class="wrow">
          <span class="s-art s-c"><Cover name={g.name} /></span>
          <div class="wtx">
            <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
            <svelte:element this={to ? 'a' : 'span'} class="wto" href={to}><b>{g.name}</b><span class="wsub">{[asked(g) === 1 ? t('1 Song') : t('{n} Songs', { n: asked(g) }), g.userId === session.user?.id ? '' : g.userName].filter(Boolean).join(' · ')}</span></svelte:element>
          </div>
          <span class="wstate {st.tone}">{st.text}</span>
          {#if g.mayDecide || g.mayCancel || none}<div class="wacts">
            {#if g.mayDecide}
              <button class="wb go" disabled={busy !== ''} onclick={() => run(g, () => v1.approveGroup(g))}>{t('Freigeben')}</button>
              <button class="wb" disabled={busy !== ''} onclick={() => run(g, () => v1.declineGroup(g.id))}>{t('Ablehnen')}</button>
            {/if}
            {#if none}<button class="wb" aria-haspopup="dialog" disabled={busy !== ''} onclick={() => songs(g)}>{t('{n} nicht gefunden', { n: none })}</button>{/if}
            {#if g.mayCancel && !(g.mayDecide && g.userId !== session.user?.id)}<button class="wb" disabled={busy !== ''} aria-busy={busy === g.id} onclick={() => cancel(g)}>{over(g) ? t('Entfernen') : t('Zurückziehen')}</button>{/if}
          </div>{/if}
        </li>
      {/each}
    </ul>
  </section>
{/if}

{#if opened}
  <Sheet title={opened.name} close={() => (opened = undefined)}>
    {#each opened.songs as s (s.id)}<div class="s-srow"><span><b>{s.title}</b><small>{s.artist}</small></span><small>{missingWord(s)}</small></div>{/each}
  </Sheet>
{/if}

<style>
  .s-art {
    width: var(--p-56);
    height: var(--p-56);
  }

  section.content {
    gap: var(--space-3);
    padding-bottom: var(--space-rail);
  }

  .wto {
    display: flex;
    flex-direction: column;
    gap: var(--space-tight);
    min-width: 0;
  }

  /* As the single requests below: on a phone the state and the buttons stand under the words, beside the picture. */
  @media (max-width: 759px) {
    .wrow {
      display: grid;
      grid-template-columns: auto minmax(0, 1fr) auto;
      gap: var(--space-2) var(--space-tight-mid);
    }

    .wrow > .wacts {
      grid-column: 2 / -1;
    }
  }

  @media (min-width: 760px) {
    .wrow {
      flex-wrap: wrap;
    }

    .wrow > .wtx {
      min-width: var(--p-160);
    }

    .wrow > .wacts {
      margin-left: auto;
    }
  }
</style>
