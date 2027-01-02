<script lang="ts">
  // What came over from the old server, and what somebody should look at.
  import type { AccessNote, ImportReport, SeerrReport } from '../api/import';
  import { t } from '../i18n';
  import Cell from '../parts/Cell.svelte';
  import Cells from '../parts/Cells.svelte';
  import { unmatchedSorted } from './flow';
  import NewNames from './NewNames.svelte';
  import NotShown from './NotShown.svelte';
  import SharedLists from './SharedLists.svelte';
  import { problemText } from './seerrMove';
  import { access, kindName, limitName, notesByKind, num } from './words';
  let { report, left = [], seerr }: { report: ImportReport | null; /** libraries that did not come over */ left?: string[]; seerr: SeerrReport | null } = $props();
  const FEW = 8;
  let all = $state(false);
  const notes = $derived(notesByKind(report?.users.library_access));
  const lost = $derived(report ? unmatchedSorted(report) : []);
  const examples = (a: AccessNote) => (a.titles?.length ? ` ${t('Zum Beispiel: {titles}', { titles: a.titles.join(', ') })}` : '');
</script>

{#snippet people(title: string, list: AccessNote[])}
  {#if list.length}
    <Cells {title}>{#each list as a, i (i)}<Cell n="person" title={a.library ? `${a.user} · ${a.library}` : a.user} sub={access(a) + examples(a)} />{/each}</Cells>
  {/if}
{/snippet}

{#if report}
  <Cells title={t('Übernommen')}>
    <Cell n="people" title={t('Personen')} value={num(report.users.in_jellyfin)} />
    <Cell n="eye" title={t('Gesehen')} value={num(report.data.played)} />
    <Cell n="bookmarkO" title={t('Merkliste')} value={num(report.data.favourites)} />
    {#if report.playlists}<Cell n="playlist" title={t('Wiedergabelisten')} value={num(report.playlists.created + report.playlists.existing)} />{/if}
  </Cells>
  <NewNames list={report.users.renamed} />
  {#if report.users.reset_required}<Cells><Cell n="key" title={report.users.old_password ? t('Noch nicht angemeldet') : t('Neues Passwort nötig')} sub={report.users.reset_names?.join(', ')} value={num(report.users.reset_required)} badValue={!report.users.old_password} /></Cells>{/if}
  <SharedLists n={report.playlists?.shared} />
  <NotShown list={report.collections?.not_shown} title={t('In Sammlungen, hier noch nicht zu sehen')} />
  {#if report.short_lists}<Cells><Cell n="warnO" title={t('Der alte Server hat nicht alles geliefert')} sub={t('Es kann etwas fehlen. Starte den Umzug später noch mal.')} /></Cells>{/if}
  {#if left.length}<Cells title={t('Nicht übernommen')}>{#each left as name, i (i)}<Cell n="folder" title={name} />{/each}</Cells>{/if}
  {#if notes.before.length}
    <Cells title={t('Sehen hier mehr als früher')}>
      {#each notes.before as a (a.user)}<Cell n="person" title={a.user} sub={a.limits?.length ? t('Früher galt: {limits}', { limits: a.limits.map(limitName).join(', ') }) : undefined} />{/each}
    </Cells>
  {/if}
  {@render people(t('Hier fehlt noch etwas'), notes.later)}
  {@render people(t('Bitte einmal durchsehen'), notes.unknown)}
  {@render people(t('Weniger Zugriff als vorher'), notes.less)}
  {@const secret = report.playlists?.private_empty}
  {#if lost.length || secret}
    <Cells title={t('Nicht gefunden')}>
      {#each all ? lost : lost.slice(0, FEW) as u (u.kind + u.name + u.year)}
        <Cell n={u.kind === 'movie' ? 'movies' : u.kind === 'collection' ? 'stack' : u.kind === 'playlist' ? 'playlist' : u.kind === 'artist' ? 'person' : 'series'} title={u.name} sub={[kindName(u.kind), u.year].filter(Boolean).join(' · ')} value={u.has_watch_data ? t('Mit Verlauf') : ''} />
      {/each}
      {#if lost.length > FEW && !all}<Cell n="hist" title={t('Alle {n} zeigen', { n: lost.length })} onclick={() => (all = true)} />{/if}
      {#if secret}<Cell n="playlist" title={t('Private Wiedergabelisten')} value={num(secret)} />{/if}
    </Cells>
  {/if}
{:else if seerr}
  <Cells title={t('Übernommen')}>
    <Cell n="requests" title={t('Anfragen')} value={num(seerr.requests.created + seerr.requests.unchanged)} />
    <Cell n="people" title={t('Personen')} value={num(seerr.users.matched)} />
    {#if seerr.servers.total}<Cell n="drives" title={t('Radarr und Sonarr')} value={num(seerr.servers.created + seerr.servers.unchanged)} />{/if}
    {#if seerr.blocklist.total}<Cell n="block" title={t('Gesperrte Titel')} value={num(seerr.blocklist.created + seerr.blocklist.unchanged)} />{/if}
    {#if seerr.issues.total}<Cell n="report" title={t('Probleme')} value={num(seerr.issues.created + seerr.issues.unchanged)} />{/if}
  </Cells>
  {#if seerr.users.unmatched.length}
    <Cells title={t('Nicht gefunden')}>{#each seerr.users.unmatched as u (u.seerrId)}<Cell n="person" title={u.name} sub={t('{a} Anfragen, {b} Probleme', { a: u.requests, b: u.issues })} />{/each}</Cells>
  {/if}
  {@const problems = seerr.problems.filter((p) => p.code !== 'user_unmatched')}
  {#if problems.length}<Cells title={t('Bitte einmal durchsehen')}>{#each problems as p (p.code + p.subject)}<Cell n="warnO" title={problemText(p)} />{/each}</Cells>{/if}
{/if}
