<script lang="ts">
  import '../gate/gate.css';
  import Btn from '#lib/parts/Btn.svelte';
  import Field from '#lib/parts/Field.svelte';
  import Lab from '#lib/parts/Lab.svelte';
  import Row from '#lib/parts/Row.svelte';
  import Segs from '#lib/parts/Segs.svelte';
  import State from '#lib/parts/State.svelte';
  import { onDestroy, onMount } from 'svelte';
  import { ApiError, v1 } from '#lib/api/client';
  import type { AccessNote, DetectedImport, ImportReport, LibrariesReport, OldServer, PathMap, Progress } from '#lib/api/import';
  import { percent } from '#lib/format';
  import { t } from '#lib/i18n';
  import { IMPORT_DIR, canLeaveOut, canTake, isPartial, looksLikeImportPath, mapsOf, matchedText, missingRoots, reduce, titlesMissing, typedMaps, unmatchedSorted, worthShowing, type Event, type ImportState } from './flow';
  import AppsSheet from './AppsSheet.svelte';
  import { FROM, PORT, readsAgain, whyMove } from './move';
  import NotShown from './NotShown.svelte';
  import SharedLists from './SharedLists.svelte';
  import { cleanUrl, isOpen } from './seerr';
  import { isShelf } from '../state/shelves';
  import { access, kindName, leftBehind, libKind, limitName, notesByKind, num as n, oldLibraryLine, skippedLine, stepLine } from './words';

  // `onfinish` is the wizard's "Weiter"; in the admin area it stays empty.
  // `onlanguage` tells the wizard which language came along; `ontitle` gives it the headline of the moment (without it the headline stands here).
  let { onfinish, onskip, onlanguage, ontitle }: { onfinish?: () => void; onskip?: () => void; ontitle?: (title: string) => void; onlanguage?: (l: LibrariesReport['language']) => void } = $props();
  let s = $state<ImportState>({ kind: 'idle' });
  // The running old server by its address, or a copy of its database (Jellyfin only; the one way that keeps the passwords).
  let way = $state<'server' | 'file'>('server');
  let from = $state<OldServer['source']>('jellyfin');
  let url = $state('');
  let key = $state(''); // only in the memory of this page
  const server = $derived(FROM[way === 'file' ? 'jellyfin' : from]);
  let dbFile = $state(`${IMPORT_DIR}/jellyfin.db`);
  let imagesDir = $state('');
  let found = $state<DetectedImport[]>([]);
  let showAll = $state(false);
  let showApps = $state(false);
  // Old folder -> folder here: typed by the person, and what the last library plan found.
  let typed = $state<Record<string, string>>({});
  let maps: PathMap[] = [];
  // Old libraries the person switched off, by their id there.
  let without = $state<string[]>([]);
  // Old libraries that have no place here, by name.
  let left = $state<string[]>([]);
  let gone = false;
  // What only looks ends with this page.
  const looks = new AbortController();
  onDestroy(() => ((gone = true), looks.abort()));
  let at = $state<Progress | null>(null);
  const watch = () => ((at = null), { signal: looks.signal, seen: (p: Progress) => void (at = p) });
  const send = (e: Event) => ((at = null), (s = reduce(s, e)));
  const fail = (error: unknown) => gone || send({ type: 'error', error, message: whyMove(error, way === 'file' ? 'jellyfin' : from, way === 'file') });
  const pathOk = $derived(looksLikeImportPath(dbFile, found.map((f) => f.path)) && (imagesDir.trim() === '' || looksLikeImportPath(imagesDir)));
  const address = $derived(cleanUrl(url));
  const ready = $derived(way === 'file' ? pathOk : address !== null && key.trim() !== '');

  // Found by the server in <config>/import (not on every build): a failure here only means "nothing to offer".
  onMount(() => {
    void v1.detectImport().then((x) => {
      found = x;
      if (!x[0]) return;
      dbFile = x[0].path;
      if (s.kind === 'idle' && !url && !key) way = 'file';
    }, () => {});
  });

  const live = (dryRun: boolean): OldServer => ({ source: from, mode: 'api', url: address ?? '', token: key.trim(), dryRun });
  const request = (dryRun: boolean) => (way === 'file' ? v1.jellyfin({ dbFile: dbFile.trim(), imagesDir: imagesDir.trim() || undefined, pathMaps: maps, dryRun }, watch()) : v1.move({ ...live(dryRun), pathMaps: maps }, watch()));
  const old = (dryRun: boolean) => {
    const more = { pathMaps: typedMaps(typed), leaveOut: without };
    return way === 'file' ? v1.oldLibraries({ dbFile: dbFile.trim(), ...more, dryRun }, watch()) : v1.moveLibraries({ ...live(dryRun), ...more }, watch());
  };
  const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

  const waits = () => !gone && s.kind === 'scanning';
  async function people() {
    try {
      // While libraries are still read half of the titles would be missing.
      if (await v1.librariesWaiting()) {
        send({ type: 'waiting' });
        while (waits() && (await v1.librariesWaiting())) await pause(2000);
        if (!waits()) return;
        send({ type: 'people' });
      }
      send({ type: 'previewed', report: await request(true) });
    } catch (error) {
      fail(error);
    }
  }
  // Libraries first: people's rights and history hang on them.
  async function plan() {
    let p: LibrariesReport;
    try {
      p = await old(true);
    } catch (error) {
      // A database that does not name its libraries still moves its people; anything else shows up there too.
      if (error instanceof ApiError && error.kind === 'offline') return void fail(error);
      return people();
    }
    maps = mapsOf(p);
    left = leftBehind(p);
    if (worthShowing(p)) send({ type: 'libraries', plan: p });
    else await people();
  }
  function check() {
    if (!ready) return;
    send({ type: 'check' });
    void plan();
  }
  async function take() {
    if (s.kind !== 'libraries') return;
    send({ type: 'take' });
    try {
      const p = await old(false);
      maps = mapsOf(p);
      send({ type: 'taken' });
      onlanguage?.(p.language);
      while (waits() && (await v1.librariesWaiting())) await pause(2000);
      if (!waits()) return;
      send({ type: 'people' });
      await people();
    } catch (error) {
      fail(error);
    }
  }
  // A large collection takes hours to read: the setup goes on, the people come later.
  function later() {
    send({ type: 'back' });
    onskip?.();
  }
  const flip = (id: string) => (without = without.includes(id) ? without.filter((x) => x !== id) : [...without, id]);
  function withoutLibraries() {
    send({ type: 'people' });
    void people();
  }
  async function run() {
    try {
      send({ type: 'finished', report: await request(false) });
      key = '';
    } catch (error) {
      if (!readsAgain(error)) return fail(error);
      await pause(2000);
      if (!gone && s.kind === 'running') await run();
    }
  }
  function start() {
    if (s.kind !== 'preview') return;
    send({ type: 'start' });
    void run();
  }
  function retry() {
    const phase = s.kind === 'failed' || s.kind === 'offline' ? s.phase : 'check';
    send({ type: 'retry' });
    void (phase === 'run' ? run() : plan());
  }
  const report = (st: ImportState): ImportReport | undefined => ('report' in st ? st.report : undefined);
  const r = $derived(report(s));
  const sorted = $derived(r ? unmatchedSorted(r) : []);
  const title = $derived(
    s.kind === 'libraries' ? t('Deine Mediatheken')
    : s.kind === 'taking' || s.kind === 'scanning' ? t('Swiftly liest deine Mediatheken ein')
    : s.kind === 'preview' ? t('Das kommt mit')
    : s.kind === 'running' ? t('Wir ziehen um')
    : s.kind === 'done' ? (isPartial(s.report) ? t('Fast alles ist da') : t('Der Umzug ist fertig'))
    : ''
  );
  $effect(() => ontitle?.(title));
  const shown = $derived(showAll ? sorted : sorted.slice(0, 8));
</script>

{#snippet waiting(say: string)}
  <div class="gate-wait"><i class="s-spin"></i><div><p class="gate-say" role="status">{say}</p>{#if stepLine(at)}<p class="gate-say count">{stepLine(at)}</p>{/if}</div></div>
{/snippet}

{#snippet rows(list: [string, string][])}
  <div class="s-group s-c">
    {#each list as [label, value] (label)}<div class="s-srow"><span>{label}</span><span class="s-val">{value}</span></div>{/each}
  </div>
{/snippet}

{#snippet words(title: string, lines: string[])}
  <div class="s-srow"><span class="lines"><b>{title}</b>{#each lines as l, i (i)}<small>{l}</small>{/each}</span></div>
{/snippet}

{#snippet notesOf(title: string, list: AccessNote[])}
  <h3 class="gate-sec">{title}</h3>
  <div class="s-group s-c">
    {#each list as a, i (i)}{@render words(a.library ? `${a.user} · ${a.library}` : a.user, [access(a), ...(a.titles?.length ? [t('Zum Beispiel: {titles}', { titles: a.titles.join(', ') })] : [])])}{/each}
  </div>
{/snippet}

{#snippet summary(rep: ImportReport)}
  <p class="gate-say big top" aria-label={t('{p} Prozent zugeordnet', { p: matchedText(rep) })}><b>{percent(matchedText(rep))}</b> {t('deiner Titel haben wir wiedergefunden.')}</p>
  <h3 class="gate-sec">{t('Personen')}</h3>
  {@render rows([
    [t('In {name}', { name: server }), n(rep.users.in_jellyfin)],
    [t('Neu angelegt'), n(rep.users.created)],
    [t('Gab es hier schon'), n(rep.users.existing)],
    [t('Passwort bleibt'), n(rep.users.password_kept + (rep.users.old_password ? rep.users.reset_required : 0))],
    [t('Neues Passwort nötig'), n(rep.users.old_password ? 0 : rep.users.reset_required)]
  ])}
  {#if rep.users.old_password && !rep.dry_run}<p class="gate-say">{t('Lass {name} laufen, bis sich alle einmal angemeldet haben.', { name: server })}</p>{/if}
  {#if rep.users.renamed?.length}
    <h3 class="gate-sec">{t('Neuer Name')}</h3>
    <div class="s-group s-c">
      {#each rep.users.renamed as r (r.to)}{@render words(r.to, [t('Den Namen „{name}“ hat hier schon ein anderes Konto.', { name: r.from })])}{/each}
    </div>
  {/if}
  {@const { before, later, unknown, less } = notesByKind(rep.users.library_access)}
  {#if before.length}
    <h3 class="gate-sec">{t('Sehen hier mehr als früher')}</h3>
    <div class="s-group s-c">
      {#each before as a (a.user)}
        {@render words(a.user, [t('Das Konto gab es hier schon, deshalb ändern wir nichts daran. Schau dir die Rechte einmal an.'), ...(a.limits?.length ? [t('Früher galt: {limits}', { limits: a.limits.map((l) => limitName(l)).join(', ') })] : [])])}
      {/each}
    </div>
  {/if}
  {#if later.length}{@render notesOf(t('Hier fehlt noch etwas'), later)}{/if}
  {#if unknown.length}{@render notesOf(t('Bitte einmal durchsehen'), unknown)}{/if}
  {#if less.length}
    {@render notesOf(t('Weniger Zugriff als vorher'), less)}
    <p class="gate-say">{t('Im Zweifel sieht jemand lieber zu wenig. Passt das nicht, gib den Zugriff bei der Person selbst frei.')}</p>
  {/if}
  <h3 class="gate-sec">{t('Verlauf und Favoriten')}</h3>
  {@render rows([
    [t('Gesehen'), n(rep.data.played)],
    [t('Angefangen'), n(rep.data.resume)],
    [t('Favoriten'), n(rep.data.favourites)]
  ])}
  {#if rep.transcoding?.read}
    <h3 class="gate-sec">{t('Live-Transcoding')}</h3>
    {@render rows([
      [t('Bei {name}', { name: server }), rep.transcoding.on_in_source ? `${t('an')}${rep.transcoding.hardware ? ` · ${rep.transcoding.hardware}` : ''}` : t('aus')],
      [t('Hier'), rep.transcoding.turn_on ? t('wird eingeschaltet') : t('bleibt wie es ist')]
    ])}
  {/if}
  <h3 class="gate-sec">{t('Titel|mehrere')}</h3>
  {@render rows(Object.entries(rep.items).map(([k, v]) => [kindName(k), `${n(v.total - v.unmatched)} / ${n(v.total)}`]))}
  {@const missed = [...left, skippedLine(rep.skipped_types)].filter(Boolean).join(', ')}
  {#if missed}
    <p class="gate-say">{t('Nicht übernommen:')} {missed}</p>
  {/if}
  <SharedLists n={rep.playlists?.shared} />
  {#if rep.collections?.not_shown?.length}
    <h3 class="gate-sec">{t('In Sammlungen, hier noch nicht zu sehen')}</h3>
    <NotShown list={rep.collections.not_shown} />
  {/if}
  {#if isPartial(rep)}
    <h3 class="gate-sec">{t('Nicht zugeordnet')} · {n(rep.unmatched_total)}</h3>
    <div class="s-group s-c">
      {#each shown as u (u.kind + u.name + u.year)}
        <div class="s-srow"><span><b>{u.name}</b><small>{kindName(u.kind)}{#if u.year} · {u.year}{/if}</small></span>{#if u.has_watch_data}<span class="s-val">{t('mit Verlauf')}</span>{/if}</div>
      {/each}
      {#if rep.playlists?.private_empty}<div class="s-srow"><span>{t('Private Wiedergabelisten')}</span><span class="s-val">{n(rep.playlists.private_empty)}</span></div>{/if}
    </div>
    {#if sorted.length > 8 && !showAll}<Btn kind="word" onclick={() => (showAll = true)}>{t('Alle {n} zeigen', { n: sorted.length })}</Btn>{/if}
    {#if titlesMissing(rep)}<p class="gate-say">{t('Tauchen diese Titel später beim Scannen auf, bekommen sie ihren Verlauf automatisch.')}</p>{/if}
  {/if}
{/snippet}

<div class="gate-form s-page">
  {#if title && !ontitle}<h2 class="imp-title">{title}</h2>{/if}
  {#if s.kind === 'idle'}
    <p class="gate-say big first">{t('Hol deine Personen, Verläufe und Favoriten herüber.')}</p>
    {#if found.length && way === 'file'}
      <div class="s-group s-c" role="group" aria-label={t('Gefunden')}>
        {#each found as f (f.path)}<Row kind="pick" title="Jellyfin {f.version}" sub="{f.path} · {t('{n} Personen', { n: f.users })}" on={dbFile === f.path} onclick={() => (dbFile = f.path)} />{/each}
      </div>
    {/if}
    <form class="form" onsubmit={(e) => (e.preventDefault(), check())}>
      {#if way === 'file'}
        <Field n="doc" label={t('Pfad zur Datei jellyfin.db')} autocapitalize="none" spellcheck="false" aria-describedby="im-h" bind:value={dbFile} />
        <Field n="image" label={t('Ordner mit Profilbildern (optional)')} autocapitalize="none" spellcheck="false" bind:value={imagesDir} />
        <p class="gate-say" id="im-h">{t('Kopiere die Datei in den Ordner import im Config-Ordner dieses Servers. Im Container heißt er {dir}. Nur dort darf Swiftly lesen.', { dir: IMPORT_DIR })}</p>
        {#if !pathOk}<p class="s-err" role="alert">{t('Der Pfad muss mit {dir}/ beginnen.', { dir: IMPORT_DIR })}</p>{/if}
      {:else}
        <div class="which"><Segs label={t('Alter Server')} list={[['jellyfin', FROM.jellyfin], ['emby', FROM.emby], ['plex', FROM.plex]]} value={from} change={(v) => (from = v)} /></div>
        <Field n="link" label={t('Adresse')} placeholder="http://192.0.2.30:{PORT[from]}" inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" enterkeyhint="next" bind:value={url} />
        <Field n="key" label={from === 'plex' ? t('Token') : t('API-Schlüssel')} type="secret" enterkeyhint="go" bind:value={key} />
        {#if from === 'jellyfin'}<p class="gate-say">{t('Den legst du in Jellyfin an: Dashboard, API-Schlüssel.')}</p>{/if}
        {#if url.trim() && !address}<p class="s-err" role="alert">{t('Die Adresse beginnt mit http:// oder https://.')}</p>
        {:else if address && isOpen(address)}<p class="gate-say">{t('Ohne https geht der Schlüssel unverschlüsselt durchs Netz.')}</p>{/if}
        {#if from !== 'jellyfin'}<p class="gate-say">{t('Passwörter kommen nicht mit.')}</p>{/if}
      {/if}
      {#if way === 'file' || from === 'jellyfin'}<div class="s-group s-c"><Row kind="choice" n="mobile" title={t('Welche Apps gehen?')} aria-haspopup="dialog" onclick={() => (showApps = true)} /></div>{/if}
      <Btn type="submit" class="s-send" disabled={!ready}>{t('Vorschau')}</Btn>
      {#if way === 'file'}<Btn kind="word" onclick={() => (way = 'server')}>{t('Adresse eingeben')}</Btn>
      {:else if from === 'jellyfin'}<Btn kind="word" onclick={() => (way = 'file')}>{t('Kopie der Datenbank nehmen')}</Btn>{/if}
      {#if onskip}<Btn kind="word" quiet onclick={onskip}>{t('Überspringen')}</Btn>{/if}
    </form>
    {#if showApps}<AppsSheet close={() => (showApps = false)} />{/if}
  {:else if s.kind === 'checking'}
    {@render waiting(way === 'file' ? t('Wir lesen die Datei. Es wird noch nichts geändert.') : t('Wir sehen beim alten Server nach. Es wird noch nichts geändert.'))}
  {:else if s.kind === 'libraries'}
    <div class="s-group s-c">
      {#each s.plan.libraries as l (l.source)}
        {@const comes = !without.includes(l.source)}
        {@const lines = [
          [libKind(l.kind), ...l.roots.map((x) => x.to ?? x.from)].filter(Boolean).join(' · '),
          oldLibraryLine(l, without),
          l.replaces.length && comes ? t('Ersetzt hier: {names}', { names: l.replaces.join(', ') }) : '',
          l.beside.length && comes ? t('Bleibt für sich: {names}', { names: l.beside.join(', ') }) : '',
          l.holdsMore && l.action !== 'skip' && comes ? t('Hier liegt mehr als früher. Wer nicht alles sehen durfte, bekommt erst mal keinen Zugriff.') : ''
        ].filter(Boolean)}
        {#if canLeaveOut(l) && !isShelf(l.kind)}
          <button type="button" class="s-srow" role="switch" aria-checked={comes} aria-label={t('{name} übernehmen', { name: l.name })} onclick={() => flip(l.source)}>
            <span class="lines"><b>{l.name}</b>{#each lines as x, i (i)}<small>{x}</small>{/each}</span><span class="s-sw"><i></i></span>
          </button>
        {:else}{@render words(l.name, lines)}{/if}
      {/each}
    </div>
    {#if !s.plan.settingsKnown}
      <p class="gate-say">{t('Ob eine Mediathek in Jellyfin ausgeschaltet war, steht nicht in der Datei. Soll eine nicht mitkommen, schalte sie hier aus.')}</p>
    {/if}
    {#if s.plan.language.action === 'unknown'}
      <p class="gate-say">{t('Die Sprache für Titel steht auch nicht drin. Die stellst du gleich selbst ein.')}</p>
    {/if}
    {#if s.plan.leftOut.length}
      <p class="gate-say">{t('In {server} gab es das nicht, deshalb bleibt es erst mal weg: {names}. Im nächsten Schritt kannst du es dazunehmen.', { server, names: s.plan.leftOut.map((x) => x.name).join(', ') })}</p>
    {/if}
    {#each missingRoots(s.plan) as from (from)}
      {@const ask = t('Wo liegt {folder} auf diesem Server?', { folder: from })}
      <div class="where"><Lab name={ask}><Field n="folder" label={ask} placeholder="/media/Filme" autocapitalize="none" spellcheck="false" bind:value={() => typed[from] ?? '', (v) => (typed = { ...typed, [from]: v })} /></Lab></div>
    {/each}
    {#if typedMaps(typed).some((m) => s.kind === 'libraries' && missingRoots(s.plan).includes(m.from))}
      <Btn class="s-send" onclick={check}>{t('Ordner prüfen')}</Btn>
    {:else if canTake(s.plan)}
      <Btn class="s-send" onclick={take}>{t('Mediatheken übernehmen')}</Btn>
    {/if}
    <Btn kind="word" quiet onclick={withoutLibraries}>{t('Ohne Mediatheken weiter')}</Btn>
  {:else if s.kind === 'taking' || s.kind === 'scanning'}
    {@render waiting(t('Danach kommen deine Personen und ihre Verläufe dran.'))}
    {#if s.kind === 'scanning'}
      <p class="gate-say">{t('Bei großen Sammlungen dauert das. Du kannst weitermachen und die Personen später unter „Umzug“ holen.')}</p>
      <Btn kind="word" onclick={later}>{t('Personen später übernehmen')}</Btn>
    {/if}
  {:else if s.kind === 'preview'}
    {@render summary(s.report)}
    <Btn class="s-send" onclick={start}>{t('Übernehmen')}</Btn>
    <Btn kind="word" quiet onclick={() => send({ type: 'back' })}>{t('Zurück')}</Btn>
  {:else if s.kind === 'running'}
    {@render waiting(t('Das kann bei großen Mediatheken ein paar Minuten dauern. Du kannst diese Seite offen lassen.'))}
  {:else if s.kind === 'done'}
    {@render summary(s.report)}
    <p class="gate-say">{t('Du kannst den Umzug später noch mal starten. Dann ändert sich nur, was neu ist.')}</p>
    {#if onfinish}<Btn class="s-send" onclick={onfinish}>{t('Weiter')}</Btn>{:else}<Btn class="s-send" onclick={() => send({ type: 'back' })}>{t('Fertig')}</Btn>{/if}
  {:else}
    <State n={s.kind === 'offline' ? 'nowifi' : 'warn'} title={s.kind === 'offline' ? t('Server antwortet nicht') : s.phase === 'check' ? t('Die Vorschau hat nicht geklappt') : t('Der Umzug hat nicht geklappt')} text={s.kind === 'offline' ? t('Läuft er noch, oder hängt das WLAN?') : s.message} alert>
      {#snippet ways()}<Btn compact n="reload" onclick={retry}>{t('Nochmal versuchen')}</Btn><Btn kind="side" compact onclick={() => send({ type: 'back' })}>{way === 'file' ? t('Pfad ändern') : t('Zurück')}</Btn>{/snippet}
    </State>
  {/if}
</div>

<style>
  .gate-form {
    margin-top: 0;
  }

  .form {
    display: grid;
    gap: var(--p-12);
  }

  .which {
    justify-self: center;
  }

  .first {
    margin-bottom: var(--p-12);
    text-align: center;
  }

  .top {
    margin-bottom: var(--p-4);
    text-align: center;
  }

  .count {
    font-variant-numeric: tabular-nums;
  }

  .top b {
    color: var(--color-text-primary);
    font-variant-numeric: tabular-nums;
  }

  .imp-title {
    font-size: var(--p-20);
    line-height: var(--p-24);
    text-align: center;
  }

  .lines small {
    display: block;
    margin-top: var(--p-2);
    overflow-wrap: anywhere;
  }

  .gate-say {
    text-align: center;
  }

  .gate-form :global(.s-cells) {
    text-align: left;
  }

  .where :global(.s-lab) {
    margin: 0;
    text-align: left;
  }
</style>
