<script lang="ts">
  import type { MusicRequest, MusicRequestKind, RequestRef } from '../../api/music';
  import { ApiError, v1 } from '../../api/client';
  import { t } from '../../i18n';
  import { askedWord, askProblem, type Asked, maySearchAgain, mayTakeBack, sureToTakeBack } from '../../music-asked';
  import { mayAskAgain } from '../../outside-music';
  import Btn from '../../parts/Btn.svelte';
  import Sheet from '../../parts/Sheet.svelte';
  import Sign from '../../parts/Sign.svelte';
  import { toast } from '../../parts/toast';
  import { askNow, leftOf } from '../../requests';
  import { musicFlag } from '../../state/music.svelte';
  import { session } from '../../state/session.svelte';

  // The only place in the browser that asks for music: the button on the page of an album or an artist. Tiles and rows only lead here.
  // A whole artist (`count`: how many albums that would be) is asked about once more first.
  type Props = { kind: MusicRequestKind; mbid: string; title: string; artist?: string; /** of a song: the picture it stands with */ cover?: string; request?: (RequestRef & Asked) | null; /** the whole request, when it is in the person's list */ row?: MusicRequest; count?: number; /** `count` is only some of them */ partial?: boolean; /** what the button says when it is not simply this page */ word?: string; changed: (r: MusicRequest | null) => void; /** reads again how it stands */ look: () => Promise<void>; /** for the foot of a sheet: words only, how it stands is said above */ foot?: boolean };
  let { kind, mbid, title, artist, cover, request, row, count = 0, partial = false, word, changed, look, foot = false }: Props = $props();
  const left = $derived(leftOf(musicFlag.rights?.left?.albums));
  let busy = $state(false);
  let sure = $state(false);
  const all = $derived(kind === 'artist');
  const who = $derived({ id: session.user?.id, manage: musicFlag.rights?.manage });

  async function doing(run: () => Promise<MusicRequest | null>, faster = false) {
    if (busy) return;
    busy = true;
    try {
      changed(await run());
      if (left) void musicFlag.refresh();
      sure = false;
    } catch (e) {
      // Somebody else asked in the meantime: how that one stands is the answer.
      if (faster && e instanceof ApiError && e.kind === 'server') await look().catch(() => {});
      if (faster && request && !mayAskAgain(request)) sure = false;
      else toast(askProblem(e), 'warn');
    } finally {
      busy = false;
    }
  }
  const ask = () => doing(() => v1.musicRequest(kind, mbid, title, artist, cover), true);
  const withdraw = async (r: MusicRequest) => {
    if (await sureToTakeBack(r)) await doing(async () => (await v1.musicWithdraw(r.id), null));
  };
  const again = (r: MusicRequest) => doing(() => v1.musicRetry(r.id));
</script>

{#if foot}
  {#if request && !mayAskAgain(request)}
    {#if row && row.id === request.id}
      {@const r = row}
      {#if maySearchAgain(r, who)}<button type="button" disabled={busy} onclick={() => again(r)}>{t('Erneut suchen')}</button>{/if}
      {#if mayTakeBack(r, who)}<button type="button" class="s-quiet" disabled={busy} onclick={() => withdraw(r)}>{t('Zurückziehen')}</button>{/if}
    {/if}
  {:else if musicFlag.rights?.request}
    <button type="button" aria-busy={busy} disabled={busy} onclick={ask}>{request ? t('Nochmal anfragen') : (word ?? askNow())}</button>
  {/if}
{:else if request && !mayAskAgain(request)}
  <div class="s-side-btn s-wait s-c" role="status">{askedWord(request).text}</div>
  <!-- The own one can be another, declined before somebody else asked: what is offered here is about the one that is shown. -->
  {#if row && row.id === request.id}
    {@const r = row}
    <div class="s-cols">
      {#if maySearchAgain(r, who)}<button type="button" class="s-col-btn s-press" disabled={busy} onclick={() => again(r)}><Sign n="reload" /><span>{t('Erneut suchen')}</span></button>{/if}
      {#if mayTakeBack(r, who)}<button type="button" class="s-col-btn s-press" disabled={busy} onclick={() => withdraw(r)}><Sign n="ccw" /><span>{t('Zurückziehen')}</span></button>{/if}
    </div>
  {/if}
{:else if musicFlag.rights?.request}
  {#if all}
    <Btn kind="side" full n="plus" onclick={() => (sure = true)}>{t('Alle Alben anfragen')}</Btn>
  {:else}
    <Btn full n="plus" {busy} onclick={ask}>{request ? t('Nochmal anfragen') : (word ?? askNow())}</Btn>
  {/if}
  {#if left}<p class="left">{left}</p>{/if}
{/if}

{#if sure}
  <Sheet title={t('Alle Alben anfragen?')} close={() => (sure = false)}>
    <p class="s-say">{title}{' · '}{!count ? t('Alben, EPs und Singles') : count === 1 ? t('1 Album') : partial ? t('mindestens {n} Alben, EPs und Singles', { n: count }) : t('{n} Alben, EPs und Singles', { n: count })}</p>
    {#snippet end()}
      <button type="button" class="s-quiet" onclick={() => (sure = false)}>{t('Abbrechen')}</button>
      <button type="button" aria-busy={busy} disabled={busy} onclick={ask}>{count > 1 && !partial ? t('Alle {n} anfragen', { n: count }) : t('Alle anfragen')}</button>
    {/snippet}
  </Sheet>
{/if}

<style>
  .left {
    margin: 0;
    font-size: var(--p-12);
    line-height: var(--p-15);
    color: var(--color-text-secondary);
  }
</style>
