<script lang="ts">
  import { v1 } from '../api/client';
  import type { Deletion, Item } from '../api/types';
  import { deletionError } from '../deletions';
  import { t } from '../i18n';
  import Area from '../parts/Area.svelte';
  import Lab from '../parts/Lab.svelte';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import { cleanReason, REASON_MAX } from '../requests';

  // Who may not delete asks for it: a film, a series or some of its seasons, and why.
  let { item, seasons = [], done, close }: { item: Pick<Item, 'id'>; seasons?: { number: number; name: string }[]; done: (d: Deletion) => void; close: () => void } = $props();
  let picked = $state<number[]>([]);
  let reason = $state('');
  let sending = $state(false);
  let problem = $state('');
  const many = $derived(seasons.length > 1);
  const all = $derived(picked.length === seasons.length);
  const off = $derived(many && !picked.length);
  const flip = (n: number) => (picked = picked.includes(n) ? picked.filter((x) => x !== n) : [...picked, n]);

  async function send() {
    if (sending || off) return;
    sending = true;
    problem = '';
    try {
      // All of them is the series itself, also with the seasons that come later.
      const d = await v1.askDeletion(item.id, many && !all ? [...picked].sort((a, b) => a - b) : [], cleanReason(reason));
      close();
      done(d);
    } catch (e) {
      problem = deletionError(e);
      sending = false;
    }
  }
</script>

<Sheet title={t('Löschen anfragen')} {close}>
  {#if many}
    <div role="group" aria-label={t('Staffeln')}>
      <Row kind="pick" title={t('Ganze Serie')} on={all ? true : picked.length ? 'mixed' : false} onclick={() => (picked = all ? [] : seasons.map((s) => s.number))} />
      {#each seasons as s (s.number)}<Row kind="pick" title={s.name} on={picked.includes(s.number)} onclick={() => flip(s.number)} />{/each}
    </div>
  {/if}
  <Lab name={t('Grund')}><Area label={t('Grund')} placeholder={t('Kann leer bleiben')} maxlength={REASON_MAX} bind:value={reason} /></Lab>
  {#if problem}<p class="s-say s-err" role="alert">{problem}</p>{/if}
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="button" aria-busy={sending} disabled={sending || off} onclick={send}>{t('Löschen anfragen')}</button>
  {/snippet}
</Sheet>
