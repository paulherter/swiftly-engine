<script lang="ts">
  import Sheet from '../parts/Sheet.svelte';
  import Row from '../parts/Row.svelte';
  import Lab from '../parts/Lab.svelte';
  import Area from '../parts/Area.svelte';
  import Field from '../parts/Field.svelte';
  import { openMenu } from '../parts/menu';
  import { v1 } from '../api/client';
  import { ISSUE_MAX, ISSUE_TYPES, cleanMessage, issueError, reportBody, typeLabel, type IssueType } from '../issues';
  import { t } from '../i18n';

  // A person reports a problem with a title (picture, sound, subtitles, other); managers see it under "Probleme".
  let { kind, tmdbId, seasons = [], season = 0, episode = 0, done, close }: { kind: 'movie' | 'tv'; tmdbId: number; seasons?: { number: number; name: string }[]; season?: number; episode?: number; done: () => void; close: () => void } = $props();
  let type = $state<IssueType>('video');
  let seasonNo = $state((() => season)());
  let episodeNo = $state((() => (episode ? String(episode) : ''))());
  let message = $state('');
  let sending = $state(false);
  let problem = $state('');

  const epNo = $derived(episodeNo.trim() === '' ? 0 : Number(episodeNo));
  const epBad = $derived(!(Number.isInteger(epNo) && epNo >= 0 && epNo <= 100000));

  async function send() {
    if (sending || epBad) return;
    sending = true;
    problem = '';
    try {
      // The server wants words; a report without any says so.
      await v1.reportIssue(reportBody(kind, tmdbId, type, cleanMessage(message) ?? t('Ohne Text'), seasonNo, epNo));
      done();
      close();
    } catch (e) {
      problem = issueError(e);
      sending = false;
    }
  }
  const pickSeason = (b: HTMLElement) =>
    openMenu(b, { title: t('Staffel'), rows: [{ number: 0, name: t('Ganze Serie') }, ...seasons].map((s) => ({ label: s.name, on: s.number === seasonNo, pick: () => (seasonNo = s.number) })) });
</script>

<Sheet title={t('Problem melden')} {close}>
  <div role="radiogroup" aria-label={t('Problem melden')}>
    {#each ISSUE_TYPES as x (x)}<Row kind="pick" role="radio" title={typeLabel(x)} on={x === type} onclick={() => (type = x)} />{/each}
  </div>
  {#if kind === 'tv' && seasons.length > 0}
    <Row kind="choice" title={t('Staffel')} value={seasons.find((s) => s.number === seasonNo)?.name ?? t('Ganze Serie')} arrow="updown" aria-haspopup="menu" onclick={(e) => pickSeason(e.currentTarget)} />
  {/if}
  <div class="gap">
    {#if kind === 'tv' && seasonNo > 0}
      <Lab name={t('Folge')}><Field label={t('Folge')} placeholder={t('Kann leer bleiben')} inputmode="numeric" autocomplete="off" aria-invalid={epBad} bind:value={episodeNo} /></Lab>
    {/if}
    <Lab name={t('Was ist los?')}><Area label={t('Was ist los?')} placeholder={t('Kann leer bleiben')} maxlength={ISSUE_MAX} bind:value={message} /></Lab>
  </div>
  {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={sending} disabled={sending || epBad} onclick={send}>{t('Melden')}</button>
  {/snippet}
</Sheet>

<style>
  .gap {
    padding-top: var(--p-12);
  }
</style>
