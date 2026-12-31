<script lang="ts">
  import type { MusicRequest, MusicRequestKind, RequestRef } from '../../api/music';
  import { ApiError, v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import { t } from '../../i18n';
  import { askedWord, type Asked, maySearchAgain, mayTakeBack, sureToTakeBack } from '../../music-asked';
  import { mayAskAgain } from '../../outside-music';
  import Btn from '../../parts/Btn.svelte';
  import Sheet from '../../parts/Sheet.svelte';
  import Sign from '../../parts/Sign.svelte';
  import { toast } from '../../parts/toast';
  import { musicFlag } from '../../state/music.svelte';
  import { session } from '../../state/session.svelte';

  // The only place in the browser that asks for music: the button on the page of an album or an artist. Tiles and rows only lead here.
  // A whole artist (`count`: how many albums that would be) is asked about once more first.
  type Props = { kind: MusicRequestKind; mbid: string; title: string; artist?: string; request?: (RequestRef & Asked) | null; /** the whole request, when it is in the person's list */ row?: MusicRequest; count?: number; /** `count` is only some of them */ partial?: boolean; /** what the button says when it is not simply this page */ word?: string; changed: (r: MusicRequest | null) => void; /** reads again how it stands */ look: () => Promise<void>; /** for the foot of a sheet: words only, how it stands is said above */ foot?: boolean };
  let { kind, mbid, title, artist, request, row, count = 0, partial = false, word, changed, look, foot = false }: Props = $props();
  let busy = $state(false);
  let sure = $state(false);
  const all = $derived(kind === 'artist');
  const who = $derived({ id: session.user?.id, manage: musicFlag.rights?.manage });

  const askText = (e: unknown) =>
    e instanceof ApiError && e.code === 'request_quota_exceeded'
      ? t('Dein Limit für Musik-Anfragen ist erreicht. Später geht es wieder.')
      : e instanceof ApiError && e.kind === 'server' && e.code === 'forbidden'
        ? t('Das darfst du nicht.')
        : errorText(e);
  async function doing(run: () => Promise<MusicRequest | null>, faster = false) {
    if (busy) return;
    busy = true;
    try {
      changed(await run());
      sure = false;
    } catch (e) {
      // Somebody else asked in the meantime: how that one stands is the answer.
      if (faster && e instanceof ApiError && e.kind === 'server') await look().catch(() => {});
      if (faster && request && !mayAskAgain(request)) sure = false;
      else toast(askText(e), 'warn');
    } finally {
      busy = false;
    }
  }
  const ask = () => doing(() => v1.musicRequest(kind, mbid, title, artist), true);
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
    <button type="button" aria-busy={busy} disabled={busy} onclick={ask}>{request ? t('Nochmal anfragen') : (word ?? t('Anfragen'))}</button>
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
    <Btn full n="plus" {busy} onclick={ask}>{request ? t('Nochmal anfragen') : (word ?? t('Anfragen'))}</Btn>
  {/if}
{/if}

{#if sure}
  <Sheet title={t('Alle Alben anfragen?')} close={() => (sure = false)}>
    <p class="s-say">{partial || !count ? t('Das sind alle Alben, EPs und Singles von {name}, die noch nicht auf deinem Server sind. Wie viele, lässt sich gerade nicht sagen.', { name: title }) : count === 1 ? t('Das ist ein Album von {name}, das noch nicht auf deinem Server ist.', { name: title }) : t('Das sind bis zu {n} Alben, EPs und Singles von {name}, die noch nicht auf deinem Server sind.', { n: count, name: title })}</p>
    {#snippet end()}
      <button type="button" class="s-quiet" onclick={() => (sure = false)}>{t('Abbrechen')}</button>
      <button type="button" aria-busy={busy} disabled={busy} onclick={ask}>{t('Alle anfragen')}</button>
    {/snippet}
  </Sheet>
{/if}
