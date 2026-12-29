<script lang="ts">
  import Sheet from '../Sheet.svelte';
  import ChipList from '../ChipList.svelte';
  import { v1 } from '../../api/client';
  import { errorText } from '../../api/error-text';
  import type { TrackRow } from '../../api/music';
  import { albumSteps, artistSteps, type AlbumForm, type EditStep } from '../../music-edit';
  import { t } from '../../i18n';

  // "Angaben bearbeiten" (administrators): fix the tags of an album with its songs, or of an artist. The values live in
  // the database and stay on a rescan; the files are never written. `changed` runs after a save so the page loads again.
  type Props = { kind: 'album' | 'artist'; id: string; title: string; artist?: string; year?: number; genres: string[]; tracks?: TrackRow[]; close: () => void; changed: () => void };
  let { kind, id, title, artist = '', year, genres, tracks = [], close, changed }: Props = $props();

  const trackForm = (x: TrackRow) => ({ id: x.id, title: x.title, number: String(x.trackNumber), disc: String(x.discNumber), artist: x.artist?.name ?? '' });
  const start = (): AlbumForm => ({ title, artist, year: year ? String(year) : '', genres: [...genres], tracks: tracks.map(trackForm) });
  const was = start();
  let f = $state<AlbumForm>(start());
  let busy = $state(false);
  let problem = $state('');
  const uid = $props.id();
  const multiDisc = $derived(new Set(tracks.map((x) => x.discNumber)).size > 1);

  const why = {
    title: () => t('Ein Name fehlt.'),
    artist: () => t('Der Künstler fehlt.'),
    year: () => t('Das Jahr passt nicht.'),
    number: () => t('Eine Nummer passt nicht.'),
    disc: () => t('Eine Disc-Nummer passt nicht.')
  };

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    const plan: { steps: EditStep[]; problem?: keyof typeof why } = kind === 'album' ? albumSteps(id, was, f) : artistSteps(id, { name: was.title, genres: was.genres }, { name: f.title, genres: f.genres });
    if (plan.problem) return void (problem = why[plan.problem]());
    if (plan.steps.length === 0) return close();
    busy = true;
    problem = '';
    try {
      // One call for the album and its tracks: the server writes them in one transaction.
      for (const s of plan.steps) await v1.editItem(s.id, s.edit);
      changed();
      close();
    } catch (err) {
      busy = false;
      problem = errorText(err);
    }
  }
</script>

<Sheet title={t('Angaben bearbeiten')} {close}>
  <form id="me-{uid}" class="f" onsubmit={save}>
    <div class="sfield"><label for="me-{uid}-title">{kind === 'album' ? t('Titel') : t('Name')}</label><input id="me-{uid}-title" type="text" maxlength="300" autocomplete="off" bind:value={f.title} /></div>
    {#if kind === 'album'}
      <div class="sfield"><label for="me-{uid}-artist">{t('Albumkünstler')}</label><input id="me-{uid}-artist" type="text" maxlength="200" autocomplete="off" bind:value={f.artist} /></div>
      <div class="sfield"><label for="me-{uid}-year">{t('Jahr')}</label><input id="me-{uid}-year" type="text" inputmode="numeric" maxlength="4" autocomplete="off" bind:value={f.year} /></div>
    {/if}
    <div class="sfield"><span class="lbl">{t('Genres')}</span><ChipList items={f.genres} label={t('Genres')} addLabel={t('Genre hinzufügen')} change={(n) => (f.genres = n)} /></div>
    {#if kind === 'album' && f.tracks.length > 0}
      <div class="sfield">
        <span class="lbl">{t('Titel im Album')}</span>
        <ul class="tracks">
          {#each f.tracks as tr, i (tr.id)}
            <li class="tr" style:--cols={multiDisc ? 2 : 1}>
              {#if multiDisc}<input class="no" type="text" inputmode="numeric" enterkeyhint="next" maxlength="2" autocomplete="off" aria-label={t('Disc von {name}', { name: was.tracks[i].title })} bind:value={tr.disc} />{/if}
              <input class="no" type="text" inputmode="numeric" enterkeyhint="next" maxlength="4" autocomplete="off" aria-label={t('Nummer von {name}', { name: was.tracks[i].title })} bind:value={tr.number} />
              <input class="nm" type="text" maxlength="300" autocomplete="off" aria-label={t('Name von {name}', { name: was.tracks[i].title })} bind:value={tr.title} />
              <input class="by" type="text" maxlength="200" autocomplete="off" placeholder={t('Künstler')} aria-label={t('Künstler von {name}', { name: was.tracks[i].title })} bind:value={tr.artist} />
            </li>
          {/each}
        </ul>
        {#if multiDisc}<p class="hint">{t('Links Disc, dann Nummer.')}</p>{/if}
      </div>
    {/if}
    <p class="hint">{t('Was du hier änderst, bleibt in Swiftly, auch wenn die Mediathek neu eingelesen wird. Die Dateien selbst ändern sich nicht.')}</p>
    {#if problem}<p class="serr" role="alert">{problem}</p>{/if}
  </form>
  {#snippet end()}
    <button type="button" class="s-quiet" onclick={close}>{t('Abbrechen')}</button>
    <button type="submit" form="me-{uid}" aria-busy={busy} disabled={busy}>{t('Speichern')}</button>
  {/snippet}
</Sheet>

<style>
  .f {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .lbl {
    font-size: 13px;
    font-weight: 600;
    color: var(--color-text-secondary);
  }
  .hint {
    font-size: 13px;
    color: var(--color-text-tertiary);
    margin: 0;
  }
  .tracks {
    list-style: none;
    margin: var(--space-2) 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .tr {
    display: grid;
    grid-template-columns: repeat(var(--cols, 1), 56px) minmax(0, 1fr);
    grid-auto-flow: row;
    gap: var(--space-2);
    align-items: center;
    padding-bottom: var(--space-3);
    border-bottom: 1px solid var(--color-border-subtle);
  }
  .tr:last-child {
    border-bottom: 0;
    padding-bottom: 0;
  }
  .tr input {
    min-width: 0;
    /* A very long name is cut with an ellipsis instead of widening the row. */
    text-overflow: ellipsis;
  }
  .nm {
    width: 100%;
  }
  .no {
    width: 56px;
    text-align: center;
    font-variant-numeric: tabular-nums;
  }
  .by {
    grid-column: 1 / -1;
    width: 100%;
    /* 16px: iOS Safari zooms the page into a smaller field on focus. */
    font-size: 16px;
  }
</style>
