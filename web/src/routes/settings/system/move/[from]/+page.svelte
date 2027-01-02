<script lang="ts">
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { admin } from '#lib/api/admin';
  import { v1 } from '#lib/api/client';
  import { errorText } from '#lib/api/error-text';
  import type { DetectedImport } from '#lib/api/import';
  import { t } from '#lib/i18n';
  import { canLeaveOut, IMPORT_DIR, looksLikeImportPath, missingRoots } from '#lib/import/flow';
  import { moveFrom, type Move } from '#lib/import/move.svelte';
  import { FROM, isFrom, PORT, type From } from '#lib/import/move';
  import AppsSheet from '#lib/import/AppsSheet.svelte';
  import MoveReport from '#lib/import/MoveReport.svelte';
  import NewNames from '#lib/import/NewNames.svelte';
  import { cleanUrl, isOpen } from '#lib/import/seerr';
  import { num, oldLibraryLine, stepLine } from '#lib/import/words';
  import { ask } from '#lib/parts/ask';
  import Btn from '#lib/parts/Btn.svelte';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import State from '#lib/parts/State.svelte';
  import { toast } from '#lib/parts/toast';
  import Form from '#lib/settings/Form.svelte';
  import { isShelf } from '#lib/state/shelves';
  import { librarySign } from '#lib/settings/library-rules';
  import { href } from '#lib/settings/pages';
  import { place } from '#lib/settings/place.svelte';
  import { requestsFlag } from '#lib/state/requests.svelte';

  const from = $derived<From>(isFrom(here.at?.params.from) ? here.at?.params.from : 'jellyfin');
  const m = $derived<Move>(moveFrom(from));
  const name = $derived(FROM[from]);
  const secret = $derived(from === 'plex' ? t('Token') : t('API-Schlüssel'));
  $effect(() => void (place.title = t('Von {name}', { name })));

  let sheet = $state<'' | 'server' | 'key' | 'file' | 'apps'>('');
  let folder = $state('');
  let found = $state<DetectedImport[]>([]);
  $effect(() => {
    // A copy of the database in the import folder; without one there is nothing to offer.
    if (from === 'jellyfin') v1.detectImport().then((x) => (found = x), () => undefined);
    if (from === 'seerr' && m.phase === 'form' && !m.url) {
      const mine = m;
      v1.seerrRead().then((r) => {
        if (r.connected && r.url && !mine.url) Object.assign(mine, { url: r.url, saved: true });
      }, () => undefined);
    }
  });

  const HIDE = '••••••••••••';
  const has = $derived(m.saved || m.key !== '');
  async function server(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return t('Die Adresse beginnt mit http:// oder https://.');
    const key = v.key.trim();
    // The saved key belongs to the saved address.
    if (!key && m.saved && url !== m.url) return t('Für eine andere Adresse brauchst du auch den Schlüssel.');
    m.url = url;
    m.file = '';
    m.bad = m.why = '';
    if (key) {
      m.key = key;
      m.saved = false;
    }
  }
  async function file(v: Record<string, string>) {
    const [db, images] = [v.db.trim(), v.images.trim()];
    if (!looksLikeImportPath(db) || (images && !looksLikeImportPath(images))) return t('Der Pfad muss mit {dir}/ beginnen.', { dir: IMPORT_DIR });
    fromFile(db, images);
  }
  function fromFile(db: string, images = '') {
    Object.assign(m, { file: db, images });
    void m.search();
  }
  async function where(v: Record<string, string>) {
    try {
      await m.place(folder, v.to.trim());
    } catch (e) {
      return errorText(e);
    }
    if (m.plan && missingRoots(m.plan).includes(folder)) return t('Den Ordner gibt es hier nicht.');
  }

  // The server goes on asking Seerr until somebody switches. Turned off without that, new requests would be lost: so the end of the move asks.
  let asked = false;
  $effect(() => {
    if (from !== 'seerr' || m.phase !== 'done' || asked) return;
    asked = true;
    void over();
  });
  async function over() {
    if (!(await admin.requests().then((r) => r.source === 'seerr', () => false))) return;
    let text = t('Noch gehen neue Anfragen an Seerr. Schaltest du Seerr ab, ohne hier umzuschalten, gehen sie verloren.');
    while (await ask(t('Anfragen ab jetzt über Swiftly Wish?'), t('Ja, umschalten'), { text, warn: false })) {
      try {
        requestsFlag.set((await admin.patchRequests('builtin')).requestsEnabled);
        return toast(t('Anfragen laufen jetzt über Swiftly Wish'));
      } catch (e) {
        text = errorText(e); // in the question that comes back: a line at the bottom would lie under it
      }
    }
  }
  function finish() {
    m.reset();
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto(href('connections'));
  }
  function stop() {
    m.reset();
    toast(t('Abgebrochen'));
  }
  const host = $derived(m.file || m.url.replace(/^https?:\/\//, ''));
</script>

{#if m.phase === 'form' || m.phase === 'search'}
  {@const wait = m.phase === 'search'}
  <Cells title={t('Alter Server')}>
    <Cell n="link" title={t('Adresse')} sub={m.url && isOpen(m.url) ? t('Unverschlüsselt') : undefined} value={m.url ? m.url.replace(/^https?:\/\//, '') : t('Eintragen')} verb={m.url ? t('Ändern') : t('Eintragen')} end="go" disabled={wait} onclick={() => (sheet = 'server')} />
    <Cell n="key" title={secret} sub={from === 'jellyfin' && !has ? t('Den legst du in Jellyfin an: Dashboard, API-Schlüssel.') : undefined} value={has ? HIDE : t('Eintragen')} verb={has ? t('Ändern') : t('Eintragen')} end="go" disabled={wait} onclick={() => (sheet = 'server')} />
    <Cell n="mag" title={wait ? t('Wird gesucht …') : t('Suchen')} sub={m.why || undefined} badSub value={wait ? stepLine(m.at) : m.file ? '' : m.bad} badValue={!wait} disabled={wait || !m.url || !has} onclick={() => ((m.file = ''), void m.search())} />
  </Cells>
  {#if from === 'jellyfin'}
    <Cells title={t('Kopie der Datenbank')}>
      {#each found as f (f.path)}<Cell n="doc" title="Jellyfin {f.version}" sub={f.path.replace(`${IMPORT_DIR}/`, '')} value={t('{n} Personen', { n: f.users })} verb={t('Wählen')} end="go" disabled={wait} onclick={() => fromFile(f.path)} />{/each}
      <Cell n="folder" title={t('Datei angeben')} verb={t('Angeben')} sub={m.file && m.bad ? m.bad : undefined} badSub end="go" disabled={wait} onclick={() => (sheet = 'file')} />
    </Cells>
    <Cells><Cell n="mobile" title={t('Welche Apps gehen?')} verb={t('Ansehen|Verb')} end="go" aria-haspopup="dialog" onclick={() => (sheet = 'apps')} /></Cells>
  {/if}
{:else if m.phase === 'found'}
  <Cells title={t('Gefunden')}><Cell n="drives" title={name} sub={host} value={from === 'seerr' ? t('{n} Anfragen', { n: num(m.seerr?.requests.total ?? 0) }) : m.people === null ? '' : m.people === 1 ? t('1 Person') : t('{n} Personen', { n: m.people })} /></Cells>
  <NewNames list={m.renamed} />
  {#if m.plan}
    <Cells title={t('Mediatheken')}>
      {#each m.plan.libraries as l (l.source)}
        {@const comes = !m.without.includes(l.source)}
        {@const notes = comes ? [l.replaces.length ? t('Ersetzt hier: {names}', { names: l.replaces.join(', ') }) : '', l.beside.length ? t('Bleibt für sich: {names}', { names: l.beside.join(', ') }) : '', l.holdsMore ? t('Hier liegt mehr als früher. Wer nicht alles sehen durfte, bekommt erst mal keinen Zugriff.') : ''].filter(Boolean).join(' · ') : ''}
        {#if canLeaveOut(l) && !isShelf(l.kind)}<Cell n={librarySign(l.kind)} title={l.name} sub={notes || undefined} on={comes} onclick={() => m.flip(l.source)} />
        {:else}<Cell n={librarySign(l.kind)} title={l.name} sub={oldLibraryLine(l, m.without)} tone="dim" />{/if}
      {/each}
      {#each missingRoots(m.plan) as r (r)}<Cell n="warnO" title={t('Wo liegt {folder} auf diesem Server?', { folder: r })} value={t('Eintragen')} verb={t('Eintragen')} end="go" onclick={() => (folder = r)} />{/each}
    </Cells>
  {/if}
  <Cells><Cell n="playO" tone="add" title={t('Übernehmen')} verb={t('Übernehmen')} onclick={() => void m.take()} /></Cells>
{:else if m.phase === 'done'}
  <MoveReport report={m.report} left={m.left} seerr={m.seerr} />
  <Cells><Cell n="tick" title={t('Fertig')} onclick={finish} /></Cells>
{:else if m.phase === 'stuck'}
  <State n="warn" title={t('Der Umzug hat nicht geklappt')} text={m.message} alert>
    {#snippet ways()}<Btn n="reload" compact onclick={() => m.again()}>{t('Nochmal')}</Btn><Btn kind="side" compact onclick={() => m.reset()}>{t('Zurück')}</Btn>{/snippet}
  </State>
{:else}
  <Cells>
    <Cell n="sync" title={t('Wird übernommen …')} sub={m.phase === 'scan' ? t('Die Mediatheken werden eingelesen') : undefined} value={stepLine(m.at)}>{#snippet tail()}<i class="s-spin small"></i>{/snippet}</Cell>
    {#if m.asksKey}<Cell n="key" title={secret} value={t('Eintragen')} verb={t('Eintragen')} end="go" onclick={() => (sheet = 'key')} />{/if}
  </Cells>
  <!-- The server ends what it was given; only the wait for its libraries can be left. -->
  {#if m.phase === 'scan' || m.asksKey}<Cells><Cell n="close" title={t('Abbrechen')} onclick={stop} /></Cells>{/if}
{/if}

{#if sheet === 'apps'}
  <AppsSheet close={() => (sheet = '')} />
{:else if sheet === 'server'}
  <Form title={t('Von {name}', { name })} ok={t('Fertig')} save={server} close={() => (sheet = '')} fields={[{ key: 'url', label: t('Adresse'), value: m.url, placeholder: `http://192.0.2.30:${PORT[from]}` }, { key: 'key', label: secret, type: 'password', placeholder: has ? HIDE : '', may: has }]} />
{:else if sheet === 'key'}
  <Form title={t('Von {name}', { name })} ok={t('Fertig')} save={async (v) => void (m.key = v.key.trim())} close={() => (sheet = '')} fields={[{ key: 'key', label: secret, type: 'password' }]} />
{:else if sheet === 'file'}
  <Form title={t('Kopie der Datenbank')} ok={t('Suchen')} save={file} close={() => (sheet = '')} fields={[{ key: 'db', label: t('Pfad zur Datei jellyfin.db'), value: m.file || `${IMPORT_DIR}/jellyfin.db` }, { key: 'images', label: t('Ordner mit Profilbildern'), value: m.images, may: true }]} />
{/if}
{#if folder}<Form title={t('Wo liegt {folder} auf diesem Server?', { folder })} ok={t('Speichern')} save={where} close={() => (folder = '')} fields={[{ key: 'to', label: t('Ordner'), value: m.typed[folder], placeholder: '/media/Filme' }]} />{/if}

<style>
  .small {
    --d: var(--p-20);

    flex: none;
  }
</style>
