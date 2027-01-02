<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import type { Coded, DeleteFile, DeletePart, DeleteStays } from '../api/types';
  import { seasonName } from '../requests';
  import { t } from '../i18n';
  import Row from '../parts/Row.svelte';
  import Sheet from '../parts/Sheet.svelte';
  import Sign from '../parts/Sign.svelte';
  import { allFacts, brokeOff, bySeason, deleteWord, filesOf, filesText, flipSeason, foldersOf, kindsText, lastWord, leftFiles, leftOver, leftText, missingText, onlyTicked, partFacts, partName, report, scaleOf, sentence, sharedText, staying, stayText, tickOf, unlisted, versionName, versionsText, whysOf } from './delete-rules';
  import type { Removal } from './removal.svelte';

  // Deletes a film or parts of a series with their files. One version of a film is a short question, everything else a list to tick.
  // Names of files and reasons stand behind an arrow. Said at once is only what changes the meaning of a tick, and every file that needs one.
  let { removal, close }: { removal: Removal; close: () => void } = $props();
  const uid = $props.id();
  const view = $derived(removal.view);
  const data = $derived(view.kind === 'choose' || view.kind === 'sending' ? view.data : null);
  const film = $derived(removal.item.kind === 'movie');
  const can = $derived(data?.parts.filter((p) => p.possible) ?? []);
  const chosen = $derived(can.filter((p) => removal.picked.includes(p.id)));
  // Without a tick there is nothing to ask about: what is left after the other version went is ticked by hand.
  const question = $derived(film && data?.parts.length === 1 && chosen.length === 1);
  const amount = $derived(data ? scaleOf(data) : () => '');
  const problem = $derived(view.kind === 'choose' ? view.problem : '');
  const word = $derived(data ? (removal.busy && !onlyTicked(chosen) ? t('Wird gelöscht …') : removal.repeat ? t('Nochmal versuchen') : deleteWord(data, removal.picked)) : '');
  const off = $derived(removal.busy || !removal.picked.length || removal.missing.length > 0);
  /** What the button itself confirms, in one line, and what needs a tick of its own. */
  const sure = $derived(filesOf(chosen).filter((f) => !f.needsTick));
  const ask = $derived(removal.open);
  /** Extras can be many: from two on they are one line with one tick, and every name is behind its arrow. */
  const extras = $derived(ask.filter((f) => f.extra));
  const packed = $derived(extras.length > 1);
  const single = $derived(packed ? ask.filter((f) => !f.extra) : ask);
  const extrasOpen = $derived(removal.missing.filter((f) => f.extra).length);
  /** Ticks these on top of the others, or takes only theirs back. */
  const flipFiles = (l: DeleteFile[], on: boolean) => removal.confirm([...removal.ticked.filter((x) => !l.some((f) => f.id === x)), ...(on ? l.map((f) => f.id) : [])]);
  const flipFile = (f: DeleteFile) => removal.confirm(removal.ticked.includes(f.id) ? removal.ticked.filter((x) => x !== f.id) : [...removal.ticked, f.id]);
  let asked = $state<HTMLElement>();
  /** To the first file without a tick: it can lie below many seasons. */
  function toMissing() {
    const row = asked?.querySelector<HTMLElement>('[data-file][aria-checked="false"], [data-file][aria-checked="mixed"]');
    row?.scrollIntoView({ block: 'nearest' });
    row?.focus({ preventScroll: true });
  }
  const stays = $derived(staying(chosen));
  const on = (p: DeletePart) => removal.picked.includes(p.id);
  const flip = (p: DeletePart) => removal.choose(on(p) ? removal.picked.filter((x) => x !== p.id) : [...removal.picked, p.id]);
  /** What is unfolded: a season with its versions, the reason of a part, the files that stay. */
  const open = new SvelteSet<string>();
  function fold(k: string) {
    if (open.delete(k)) return;
    open.add(k);
    // What unfolds at the lower edge would open out of sight.
    void tick().then(() => (k === 'rest' ? last?.scrollIntoView({ block: 'nearest' }) : document.getElementById(`${uid}-${k}`)?.scrollIntoView({ block: 'nearest' })));
  }
  let last = $state<HTMLElement>();
  /** So many paths of a delete that broke off stand there at once; more of them would push the new list away. */
  const FEW = 5;
  /** Nothing can go, for more than one reason: a line for each season or version, and every reason stands there once from the start. */
  const reasons = $derived.by(() => {
    const l = view.kind === 'stuck' ? (view.parts ?? []) : [];
    if (whysOf(l).length < 2) return [];
    return film ? l.map((p) => ({ k: p.id, name: partName(p, l), parts: [p] })) : bySeason(l).map((g) => ({ k: `s${g.season}`, name: seasonName(g.season), parts: g.parts }));
  });
  const reason = $derived(view.kind === 'stuck' ? view.parts?.find((p) => sentence(p, p.why)) : undefined);
  $effect.pre(() => {
    const told = new Set<string>();
    for (const g of reasons) {
      const fresh = whysOf(g.parts).filter((w) => !told.has(w));
      fresh.forEach((w) => told.add(w));
      if (fresh.length) untrack(() => open.add(g.k));
    }
  });
  /** Looked at again on a press: the buttons stay where they are, so the second press of a double click meets the same one. */
  let again = $state(false);
  function lookAgain() {
    if (view.kind !== 'stuck') return;
    again = true;
    void removal.look();
  }

  onMount(() => () => removal.left());
  // The button that was pressed can be gone with what it did: the keyboard stays in the window.
  let top: HTMLElement;
  $effect(() => {
    void [view, removal.broke];
    if (document.activeElement === document.body) top.closest('dialog')?.focus({ preventScroll: true });
    if (view.kind !== 'loading') again = false;
  });
  // Gone, and nothing more to say about it: the window goes, too. What is still there of it is said first: a subtitle, or a file with
  // an episode of a season that was not ticked.
  const beside = $derived(view.kind === 'done' ? leftOver(view.data, view.answer) : []);
  const lies = $derived(view.kind === 'done' ? leftFiles(view.answer) : []);
  const strange = $derived(view.kind === 'done' ? unlisted(view.answer) : []);
  $effect(() => {
    if (view.kind === 'done' && !beside.length && !lies.length && !strange.length) done();
  });
  function done() {
    removal.finish();
    close();
  }
</script>

{#snippet arrow(k: string)}<Sign n={open.has(k) ? 'up' : 'down'} s={13} />{/snippet}
{#snippet folders(c: Coded | undefined)}
  {#each c ? foldersOf(c) : [] as f}<span class="where">{f}</span>{/each}
{/snippet}
<!-- Paths of files under a heading. -->
{#snippet paths(head: string, l: string[])}
  {#if l.length}
    <section class="stays" aria-label={head}>
      <h4>{head}</h4>
      <ul>{#each l as p}<li><b>{p}</b></li>{/each}</ul>
    </section>
  {/if}
{/snippet}
{#snippet going(sub?: string)}
  {#if sure.length}
    <Row title={kindsText(sure, chosen, film)} {sub} aria-expanded={open.has('files')} aria-controls="{uid}-files" onclick={() => fold('files')}>{#snippet tail()}{@render arrow('files')}{/snippet}</Row>
    <div id="{uid}-files">
      {#if open.has('files')}<ul class="stays">{#each sure as f (f.id)}<li><b>{f.path}</b></li>{/each}</ul>{/if}
    </div>
  {/if}
{/snippet}
{#snippet file(f: DeleteFile)}<Row kind="pick" data-file title={f.path} on={removal.ticked.includes(f.id)} disabled={removal.busy} onclick={() => flipFile(f)} />{/snippet}
{#snippet asking()}
  {#if ask.length}
    <div class="list ask" role="group" aria-labelledby="{uid}-ask" bind:this={asked}>
      <h4 id="{uid}-ask">{t('Geht auch weg')}</h4>
      {#if ask.length > 1}<Row kind="pick" title={t('Alle')} sub={kindsText(ask, [], false)} on={removal.missing.length ? (removal.missing.length < ask.length ? 'mixed' : false) : true} disabled={removal.busy} onclick={() => removal.confirm(removal.missing.length ? ask.map((f) => f.id) : [])} />{/if}
      {#each single as f (f.id)}{@render file(f)}{/each}
      {#if packed}
        {@const name = t('{n} Extras', { n: extras.length })}
        <div class="season more">
          <Row kind="pick" data-file title={name} sub={kindsText(extras, [], false)} on={extrasOpen ? (extrasOpen < extras.length ? 'mixed' : false) : true} disabled={removal.busy} onclick={() => flipFiles(extras, extrasOpen > 0)} />
          <button type="button" class="fold" aria-expanded={open.has('extras')} aria-controls="{uid}-extras" aria-label={t('{n} Extras zeigen', { n: extras.length })} onclick={() => fold('extras')}>{@render arrow('extras')}</button>
        </div>
        <div class="versions" id="{uid}-extras" role="group" aria-label={name}>{#if open.has('extras')}{#each extras as f (f.id)}{@render file(f)}{/each}{/if}</div>
      {/if}
    </div>
  {/if}
{/snippet}
{#snippet rest(l: DeleteStays[])}
  {#if l.length}
    <Row title={stayText(l)} aria-expanded={open.has('rest')} onclick={() => fold('rest')}>{#snippet tail()}{@render arrow('rest')}{/snippet}</Row>
    {#if open.has('rest')}
      <section class="stays" aria-label={t('Das bleibt')}>
        <ul><!-- Not by name: two folders can have a file of the same one. -->{#each l as s}<li>{#if s.code !== 'more'}<b>{s.name}</b>{/if}<small>{sentence(s, s.text)}</small></li>{/each}</ul>
      </section>
    {/if}
  {/if}
{/snippet}
<!-- What can not go is no tick but a button that says why. -->
{#snippet blocked(k: string, name: string, l: DeletePart[])}
  <div class="no">
    <Row title={name} aria-expanded={open.has(k)} aria-controls="{uid}-{k}" onclick={() => fold(k)}>{#snippet tail()}<small>{t('Geht nicht')}</small>{@render arrow(k)}{/snippet}</Row>
  </div>
  <div class="why" id="{uid}-{k}" role="status">{#if open.has(k)}{#each l as p, n (p.id)}{#if whysOf(l.slice(0, n + 1)).length > whysOf(l.slice(0, n)).length}<p>{sentence(p, p.why)}{@render folders(p)}</p>{/if}{/each}{/if}</div>
{/snippet}
{#snippet part(p: DeletePart, name: string)}
  {#if p.possible}<Row kind="pick" title={name} sub={partFacts([p], amount)} on={on(p)} disabled={removal.busy} onclick={() => flip(p)} />{:else}{@render blocked(p.id, name, [p])}{/if}
{/snippet}

<Sheet title={question ? t('„{title}“ löschen?', { title: removal.item.title }) : t('„{title}“ löschen', { title: removal.item.title })} close={view.kind === 'done' ? done : close}>
  <div bind:this={top}></div>
  {#if removal.broke}
    {@const broke = removal.broke}
    <div role="alert">
      <p class="s-say bad">{brokeOff(broke.answer)}</p>
      <ul class="told">{#each report(broke.data, broke.answer) as l (l.id)}<li><b>{l.name}</b>{#if l.gone}<small>{l.gone}</small>{/if}{#if l.left}<small class="bad">{l.left}</small>{/if}</li>{/each}</ul>
    </div>
    {@const l = leftFiles(broke.answer)}
    {#if l.length > FEW}
      <Row title={leftText(l.length)} aria-expanded={open.has('left')} onclick={() => fold('left')}>{#snippet tail()}{@render arrow('left')}{/snippet}</Row>
    {/if}
    <div id="{uid}-left">{#if l.length <= FEW || open.has('left')}{@render paths(t('Liegt noch da'), l)}{/if}</div>
    {@render paths(t('Weg, stand aber nicht in der Liste'), unlisted(broke.answer))}
  {/if}
  {#if removal.note === 'changed'}
    <p class="s-say bad" role="alert">{removal.changed || t('Es hat sich etwas geändert. Es wurde nichts gelöscht. Sieh es dir noch mal an.')}</p>
  {:else if removal.note === 'lost' && view.kind !== 'gone'}
    <p class="s-say bad" role="alert">{view.kind === 'choose' ? t('Die Verbindung war weg. Das hier ist noch da.') : view.kind === 'stuck' ? t('Die Verbindung war weg. Es ist nicht klar, was gelöscht ist.') : t('Die Verbindung war weg. Swiftly sieht nach, was noch da ist.')}</p>
  {/if}

  {#if view.kind === 'loading'}
    {#if removal.note !== 'lost'}<p class="s-say" role="status">{t('Swiftly sieht nach, was da ist.')}</p>{/if}
    <div class="wait" aria-busy="true"><span class="s-sk s-c"></span><span class="s-sk s-c"></span></div>
  {:else if view.kind === 'running'}
    <p class="s-say" role="status">{t('Dieser Titel wird gerade gelöscht.')} {t('Sobald es fertig ist, siehst du hier, was noch da ist.')}</p>
  {:else if view.kind === 'stuck'}
    {#if reasons.length}
      <div role="alert">{#each reasons as g (g.k)}{@render blocked(g.k, g.name, g.parts)}{/each}</div>
    {:else}
      <p class="s-say" role="alert">{(reason && sentence(reason, reason.why)) || view.text}{@render folders(reason)}</p>
    {/if}
  {:else if view.kind === 'gone'}
    <p class="s-say" role="status">{t('Der Titel ist nicht mehr in der Mediathek.')}</p>
  {:else if view.kind === 'done'}
    <p class="s-say" role="status">{t('Gelöscht.')}</p>
    {@render paths(t('Liegt noch da'), lies)}
    {@render paths(t('Weg, stand aber nicht in der Liste'), strange)}
    {@render rest(beside)}
  {:else if data}
    {#if question && sure.length}
      {@render going(partFacts([{ ...data.parts[0], files: 0, requests: 0, watched: false, searching: false }], amount))}
    {:else if question}
      <p class="s-say">{[data.parts[0].files > 0 && filesText(data.parts[0].files), partFacts([{ ...data.parts[0], files: 0, requests: data.parts[0].files ? 0 : data.parts[0].requests, watched: !!data.parts[0].watched && !data.parts[0].files, searching: !!data.parts[0].searching && !data.parts[0].files }], amount)].filter(Boolean).join(' · ')}</p>
    {:else}
      <div class="list" role="group" aria-label={film ? t('Fassungen') : t('Staffeln')}>
        {#if film}
          {#each data.parts as p (p.id)}{@render part(p, partName(p, data.parts))}{/each}
        {:else}
          {#if can.length > 1}<Row kind="pick" title={t('Alle')} sub={allFacts(can, amount)} on={tickOf(can, removal.picked)} disabled={removal.busy} onclick={() => removal.choose(chosen.length === can.length ? [] : can.map((p) => p.id))} />{/if}
          {#each bySeason(data.parts) as g (g.season)}
            {@const name = seasonName(g.season)}
            {@const free = g.parts.filter((p) => p.possible)}
            {@const k = `s${g.season}`}
            {@const shared = sharedText(g.parts, chosen)}
            {#if !free.length}
              {@render blocked(k, name, g.parts)}
            {:else}
              {@const no = g.parts.filter((p) => !p.possible).map((p) => t('{what} geht nicht', { what: versionName(p, data.parts) }))}
              <div class="season" class:more={g.parts.length > 1}>
                <Row kind="pick" title={name} sub={[partFacts(free, amount), ...no].filter(Boolean).join(' · ')} on={tickOf(g.parts, removal.picked)} disabled={removal.busy} onclick={() => removal.choose(flipSeason(g.parts, removal.picked))} />
                {#if g.parts.length > 1}
                  <button type="button" class="fold" aria-expanded={open.has(k)} aria-label={t('{season}, Fassungen: {what}', { season: name, what: versionsText(g.parts) })} onclick={() => fold(k)}><small>{versionsText(g.parts)}</small>{@render arrow(k)}</button>
                {/if}
              </div>
              {#if shared}<p class="s-say s-small shared" role="status">{shared}</p>{/if}
              {#if g.parts.length > 1 && open.has(k)}
                <div class="versions" id="{uid}-{k}" role="group" aria-label={name}>{#each g.parts as p (p.id)}{@render part(p, versionName(p, data.parts))}{/each}</div>
              {/if}
            {/if}
          {/each}
        {/if}
      </div>
    {/if}
    <!-- What goes for sure first, then what goes as well and needs a tick. -->
    {#if !question}{@render going()}{/if}
    {@render asking()}
    <div class="last" bind:this={last} class:still={open.has('rest')}>
      {@render rest(stays)}
      {#if lastWord(chosen, data?.parts ?? [])}<p class="s-say s-small foot">{lastWord(chosen, data?.parts ?? [])}</p>{/if}
      {#if removal.missing.length && !removal.busy}<button type="button" class="s-say s-small todo" onclick={toMissing}>{missingText(removal.missing.length)}</button>{/if}
    </div>
    {#if problem}<p class="s-say bad" role="alert">{problem}</p>{/if}
    {#if removal.busy && !onlyTicked(chosen)}<p class="s-say" role="status">{t('Wird gelöscht. Du kannst das Fenster schließen, es läuft weiter.')}</p>{/if}
  {/if}

  {#snippet end()}
    {#if data}
      <button type="button" class="s-quiet" onclick={close}>{removal.busy ? t('Schließen') : t('Abbrechen')}</button>
      <!-- Not `disabled` while it runs: the keyboard would lose its place. The second press of a double click never deletes. -->
      <button type="button" class="s-warn go" class:off aria-disabled={off} aria-busy={removal.busy} onclick={(e) => !off && e.detail < 2 && void removal.send()}>{word}</button>
    {:else if view.kind === 'running'}
      <button type="button" class="s-quiet" onclick={close}>{t('Schließen')}</button>
      <button type="button" class="go off" aria-disabled="true" aria-busy="true">{t('Wird gelöscht …')}</button>
    {:else if (view.kind === 'stuck' && view.retry) || (view.kind === 'loading' && again)}
      <button type="button" class="s-quiet" onclick={close}>{t('Schließen')}</button>
      <button type="button" class="go" class:off={again} aria-disabled={again} aria-busy={again} onclick={lookAgain}>{t('Noch mal nachsehen')}</button>
    {:else}
      <button type="button" class="s-quiet" onclick={view.kind === 'done' ? done : close}>{view.kind === 'loading' ? t('Abbrechen') : t('Schließen')}</button>
    {/if}
  {/snippet}
</Sheet>

<style>
  .wait {
    display: grid;
    gap: var(--p-12);
    padding: var(--p-4) var(--p-20) var(--p-20);
  }

  .wait span {
    height: var(--p-32);
  }

  /* a file name without a space in it */
  .list :global(b),
  .list :global(small) {
    overflow-wrap: anywhere;
  }

  /* a row that is reached with the keyboard does not stop behind the last lines */
  .list :global(button),
  .why {
    scroll-margin: var(--p-60) 0 var(--p-120);
  }

  .season {
    position: relative;
  }

  /* room for the versions, left of the ring */
  .season.more :global(.s-srow > span) {
    padding-right: var(--p-120);
  }

  .fold {
    position: absolute;
    top: 0;
    right: var(--p-48);
    height: 100%;
    min-width: var(--p-44);
    padding: 0 var(--p-8);
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--p-6);
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  .fold small {
    font: inherit;
  }

  .versions {
    padding-left: var(--p-20);
  }

  .no :global(b),
  .no :global(small) {
    color: var(--color-text-tertiary);
  }

  .why p {
    padding: 0 var(--p-20) var(--p-12);
    font-size: var(--p-13);
    line-height: var(--p-17);
    color: var(--color-text-secondary);
    overflow-wrap: anywhere;
  }

  .versions .why p {
    padding-left: var(--p-20);
  }

  .where {
    display: block;
    margin-top: var(--p-4);
    overflow-wrap: anywhere;
  }

  .shared {
    margin-top: calc(-1 * var(--p-4));
  }

  /* always in sight, however many seasons there are; unfolded it scrolls with them */
  .last {
    display: flow-root;
    position: sticky;
    bottom: 0;
    background: var(--color-surface-control);
  }

  .last.still {
    position: static;
  }

  .ask h4 {
    padding: var(--p-12) var(--p-20) var(--p-4);
  }

  .foot {
    padding-top: var(--p-8);
  }

  /* reads like the line above it; a press goes to the file */
  :global(.s-sheet) .todo {
    display: block;
    width: 100%;
    margin-bottom: var(--p-2);
    padding-bottom: var(--p-10);
    text-align: left;
  }

  .bad {
    color: var(--color-status-error);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .told,
  .stays {
    padding: var(--p-4) var(--p-20) var(--p-12);
  }

  h4 {
    margin: 0;
    font-size: var(--p-13);
    font-weight: 600;
    line-height: var(--p-17);
    color: var(--color-text-secondary);
  }

  li {
    padding: var(--p-6) 0;
  }

  li b,
  li small {
    display: block;
    overflow-wrap: anywhere;
  }

  li b {
    font-weight: 500;
  }

  li small {
    margin-top: var(--p-2);
    font-size: var(--p-13);
    line-height: var(--p-17);
    color: var(--color-text-tertiary);
  }

  li small.bad {
    color: var(--color-status-error);
  }

  /* stronger than the one line of the other windows: long words take a second one */
  :global(.s-sheet .s-end) .go {
    min-width: 0;
    padding-block: var(--p-6);
    white-space: normal;
    text-wrap: balance;
  }

  .go.off {
    color: var(--color-text-tertiary);
  }
</style>
