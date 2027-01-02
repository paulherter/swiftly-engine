<script lang="ts">
  // Soulseek and Usenet: the two that fetch albums themselves. How each is reached, what both take, and what they are working on.
  import { onMount } from 'svelte';
  import { admin, type SlskdInput, type SlskdView, type UsenetInput, type UsenetView } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { t } from '#lib/i18n';
  import { cleanUrl } from '#lib/import/seerr';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { openMenu } from '#lib/parts/menu';
  import Sign from '#lib/parts/Sign.svelte';
  import { toast } from '#lib/parts/toast';
  import { bare } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import DetailRow from '#lib/settings/DetailRow.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { allHeld, allWanted, FORMATS, formatRows, formatWord, heldLine, inOrder, ownSpeed, ownTries, problem, sameFormats, slskdBody, slskdTrouble, usenetBody, wantedLine, type Held, type Wanted } from '#lib/settings/music-sources';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  type Data = { slskd: SlskdView | null; usenet: UsenetView | null; wanted: Wanted[]; held: Held[] };
  type Asked = 'slskd' | 'usenet' | 'prowlarr' | 'sab' | 'formats' | 'formats-slskd' | 'formats-usenet';
  let view = $state<Load<Data>>(loading);
  let sheet = $state<Asked | null>(null);
  let busy = $state(false);
  /** how the saved connections stand; undefined = being asked, '' = all is well */
  let bad = $state<{ slskd?: string; prowlarr?: string; sab?: string }>({});

  const fetchAll = async (): Promise<Data> => {
    const [slskd, usenet, wanted, held] = await Promise.all([admin.slskd(), admin.usenet(), allWanted(), allHeld()]);
    return { slskd, usenet, wanted, held };
  };
  async function load() {
    view = loading;
    view = await settle(fetchAll);
    look();
  }
  onMount(() => void load());
  const now = () => (view.kind === 'ready' ? view.data : null);
  const put = (part: Partial<Data>) => void (view.kind === 'ready' && (view = { kind: 'ready', data: { ...view.data, ...part } }));
  async function lists() {
    const [wanted, held] = await Promise.all([allWanted(), allHeld()]);
    put({ wanted, held });
  }

  /** Asks the services: a key that went bad shows before the next album needs it. */
  function look() {
    void lookSlskd();
    void lookUsenet();
  }
  async function lookSlskd() {
    const v = now()?.slskd;
    if (!v?.enabled) return;
    bad.slskd = undefined;
    bad.slskd = await admin.slskdTest({ url: v.url, downloadsDir: v.downloadsDir }).then(slskdTrouble, errorText);
  }
  async function lookUsenet() {
    const v = now()?.usenet;
    if (!v?.enabled) return;
    bad.prowlarr = bad.sab = undefined;
    try {
      const p = await admin.usenetTest({ prowlarrUrl: v.prowlarrUrl, sabUrl: v.sabUrl, completeDir: v.completeDir });
      bad.prowlarr = '';
      bad.sab = p.completeDirOk === false ? t('Den Ordner kann der Server nicht lesen.') : '';
    } catch (e) {
      // The server keeps which of the two it was.
      const after = await admin.usenet().catch(() => null);
      const [prowlarr, sab] = [problem('Prowlarr', after?.prowlarrProblem), problem('SABnzbd', after?.sabProblem)];
      bad.prowlarr = prowlarr || (sab ? '' : errorText(e));
      bad.sab = sab;
    }
  }

  const said = (e: unknown) => toast(errorText(e), 'warn');
  const NO_URL = () => t('Die Adresse beginnt mit http:// oder https://.');
  const NEW_KEY = () => t('Für eine andere Adresse brauchst du auch den Schlüssel.');
  /** One change of a saved connection: it shows at once and goes back when the server refuses. */
  async function setSlskd(patch: Partial<SlskdInput>) {
    const was = now()?.slskd;
    if (!was) return;
    const { apiKey: _, ...seen } = patch;
    put({ slskd: { ...was, ...seen } });
    try {
      put({ slskd: await admin.slskdSave(slskdBody(was, patch)) });
    } catch (e) {
      put({ slskd: was });
      throw e;
    }
  }
  async function setUsenet(patch: Partial<UsenetInput>) {
    const was = now()?.usenet;
    if (!was) return;
    const { prowlarrApiKey: _, sabApiKey: __, ...seen } = patch;
    put({ usenet: { ...was, ...seen } });
    try {
      put({ usenet: await admin.usenetSave(usenetBody(was, patch)) });
    } catch (e) {
      put({ usenet: was });
      throw e;
    }
  }

  /** The sheet of slskd: what is missing is asked for by the form, what is wrong is said in it. */
  async function slskdWay(v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return NO_URL();
    const body = { url, downloadsDir: v.dir.trim(), ...(v.key.trim() ? { apiKey: v.key.trim() } : {}) };
    try {
      if (now()?.slskd) await setSlskd(body);
      else put({ slskd: await admin.slskdSave({ mode: 'fallback', formats: FORMATS, minSpeedKib: 0, enabled: true, ...body }) });
    } catch (e) {
      return errorText(e);
    }
    void lookSlskd();
  }
  async function usenetWay(v: Record<string, string>) {
    const [prowlarrUrl, sabUrl] = [cleanUrl(v.prowlarr), cleanUrl(v.sab)];
    if (!prowlarrUrl || !sabUrl) return NO_URL();
    try {
      put({ usenet: await admin.usenetSave({ prowlarrUrl, prowlarrApiKey: v.prowlarrKey.trim(), sabUrl, sabApiKey: v.sabKey.trim(), completeDir: v.dir.trim(), ...(v.category.trim() ? { category: v.category.trim() } : {}), formats: FORMATS, afterTries: 3, enabled: true }) });
    } catch (e) {
      return errorText(e);
    }
    void lookUsenet();
  }
  async function prowlarrWay(was: UsenetView, v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return NO_URL();
    if (url !== was.prowlarrUrl && !v.key.trim()) return NEW_KEY();
    try {
      await setUsenet({ prowlarrUrl: url, ...(v.key.trim() ? { prowlarrApiKey: v.key.trim() } : {}) });
    } catch (e) {
      return errorText(e);
    }
    void lookUsenet();
  }
  async function sabWay(was: UsenetView, v: Record<string, string>) {
    const url = cleanUrl(v.url);
    if (!url) return NO_URL();
    if (url !== was.sabUrl && !v.key.trim()) return NEW_KEY();
    try {
      await setUsenet({ sabUrl: url, completeDir: v.dir.trim(), category: v.category.trim() || 'music', ...(v.key.trim() ? { sabApiKey: v.key.trim() } : {}) });
    } catch (e) {
      return errorText(e);
    }
    void lookUsenet();
  }

  async function formats(l: string[], which: Asked) {
    const next = inOrder(l);
    if (!next.length) return toast(t('Wähl mindestens ein Format.'), 'warn');
    const d = now();
    try {
      if (d?.slskd && which !== 'formats-usenet' && !sameFormats(next, d.slskd.formats)) await setSlskd({ formats: next });
      if (d?.usenet && which !== 'formats-slskd' && !sameFormats(next, d.usenet.formats)) await setUsenet({ formats: next });
    } catch (e) {
      said(e);
    }
  }

  async function drop(name: 'Soulseek' | 'Usenet') {
    if (!(await ask(t('{name} entfernen?', { name }), t('Entfernen'), { text: t('Musik und Dateien bleiben.') }))) return;
    try {
      await (name === 'Soulseek' ? admin.slskdDelete() : admin.usenetDelete());
      put(name === 'Soulseek' ? { slskd: null } : { usenet: null });
    } catch (e) {
      // In the middle of a search it is only switched off.
      said(e);
      await load();
    }
  }

  async function run(d: Data) {
    busy = true;
    try {
      const all = [...(d.slskd?.enabled ? [await admin.slskdRun()] : []), ...(d.usenet?.enabled ? [await admin.usenetRun()] : [])];
      const sum = (k: 'searched' | 'grabbed' | 'imported') => all.reduce((n, r) => n + r[k], 0);
      toast(t('Fertig: {a} gesucht, {b} geholt, {c} übernommen', { a: sum('searched'), b: sum('grabbed'), c: sum('imported') }));
      await lists();
    } catch (e) {
      said(e);
    }
    busy = false;
  }
  async function act(send: () => Promise<unknown>) {
    try {
      await send();
      await lists();
    } catch (e) {
      said(e);
    }
  }
  const wantedMenu = (at: HTMLElement, w: Wanted) =>
    openMenu(at, {
      title: w.title,
      rows: [
        ...(w.stage === 'wanted' ? [{ n: 'mag' as const, label: t('Jetzt suchen'), pick: () => void act(() => admin.wantedRetry(w.requestId)) }] : []),
        { n: 'trash', label: t('Entfernen'), warn: true, pick: () => void act(() => admin.wantedCancel(w.requestId)) }
      ]
    });
  const heldMenu = (at: HTMLElement, q: Held) =>
    openMenu(at, {
      title: q.title,
      rows: [
        { n: 'check', label: t('Übernehmen'), pick: () => void act(() => (q.usenet ? admin.usenetQuarantineRelease(q.id) : admin.quarantineRelease(q.id))) },
        { n: 'trash', label: t('Löschen'), warn: true, pick: () => void (async () => (await ask(t('„{name}“ löschen?', { name: q.title }), t('Löschen'), { text: t('Die Dateien sind dann weg.') })) && (await act(() => (q.usenet ? admin.usenetQuarantineDelete(q.id) : admin.quarantineDelete(q.id)))))() }
      ]
    });

  const word = (b: string | undefined) => (b === undefined ? t('Wird geprüft …') : b ? '' : t('Verbunden'));
  const WHEN: ['fallback' | 'primary', string][] = [['fallback', t('Nur ohne Lidarr')], ['primary', t('Immer')]];
  const title = (x: { title: string; artist?: string | null }) => [x.title, x.artist].filter(Boolean).join(' · ');
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {@const s = d.slskd}
    {@const u = d.usenet}
    <Cells title={t('Soulseek')}>
      {#if s}
        <Cell n="link" title={t('Verbindung')} sub={(s.enabled && bad.slskd) || bare(s.url)} badSub={s.enabled && !!bad.slskd} value={s.enabled ? word(bad.slskd) : ''} end="go" verb={t('Ändern')} onclick={() => (sheet = 'slskd')} />
        <Cell n="check" title={t('Eingeschaltet')} on={s.enabled} onclick={() => void setSlskd({ enabled: !s.enabled }).then(lookSlskd, said)} />
        <Choice n="stack" title={t('Alben holen')} list={WHEN} value={s.mode} change={(mode) => void setSlskd({ mode }).catch(said)} />
      {:else}<Cell n="plus" tone="add" title={t('Soulseek verbinden')} verb={t('Verbinden')} onclick={() => (sheet = 'slskd')} />{/if}
    </Cells>
    <Cells title={t('Usenet')}>
      {#if u}
        <Cell n="link" title={t('Prowlarr')} sub={(u.enabled && bad.prowlarr) || bare(u.prowlarrUrl)} badSub={u.enabled && !!bad.prowlarr} value={u.enabled ? word(bad.prowlarr) : ''} end="go" verb={t('Ändern')} onclick={() => (sheet = 'prowlarr')} />
        <Cell n="link" title={t('SABnzbd')} sub={(u.enabled && bad.sab) || bare(u.sabUrl)} badSub={u.enabled && !!bad.sab} value={u.enabled ? word(bad.sab) : ''} end="go" verb={t('Ändern')} onclick={() => (sheet = 'sab')} />
        <Cell n="check" title={t('Eingeschaltet')} on={u.enabled} onclick={() => void setUsenet({ enabled: !u.enabled }).then(lookUsenet, said)} />
      {:else}<Cell n="plus" tone="add" title={t('Usenet verbinden')} verb={t('Verbinden')} onclick={() => (sheet = 'usenet')} />{/if}
    </Cells>
    {#if s || u}
      <Cells>
        {#if s && u && !sameFormats(s.formats, u.formats)}
          <Cell n="music" title={t('Formate bei Soulseek')} value={formatWord(s.formats)} end="menu" onclick={() => (sheet = 'formats-slskd')} />
          <Cell n="music" title={t('Formate bei Usenet')} value={formatWord(u.formats)} end="menu" onclick={() => (sheet = 'formats-usenet')} />
        {:else}<Cell n="music" title={t('Formate')} value={formatWord((s ?? u)!.formats)} end="menu" onclick={() => (sheet = 'formats')} />{/if}
      </Cells>
      <Cells title={t('Gesucht')}>
        {#each d.wanted as w (`${w.usenet}${w.requestId}`)}
          {#if w.stage === 'imported'}<Cell n="check" title={title(w)} sub={wantedLine(w)} />
          {:else}<Cell n={w.stage === 'downloading' ? 'down2' : 'mag'} title={title(w)} sub={wantedLine(w)} aria-haspopup="menu" onclick={(e) => wantedMenu(e.currentTarget, w)}>{#snippet tail()}<Sign n="dots" />{/snippet}</Cell>{/if}
        {:else}<Cell tone="nix" title={t('Nichts gesucht')} />{/each}
        {#if d.wanted.some((w) => w.stage === 'wanted')}<Cell n="reload" title={busy ? t('Wir suchen …') : t('Jetzt suchen')} verb={t('Suchen')} disabled={busy || !(s?.enabled || u?.enabled)} onclick={() => void run(d)} />{/if}
      </Cells>
    {/if}
    {#if d.held.length}
      <Cells title={t('Quarantäne')}>
        {#each d.held as q (`${q.usenet}${q.id}`)}<Cell n="warnO" title={title(q)} sub={heldLine(q)} aria-haspopup="menu" onclick={(e) => heldMenu(e.currentTarget, q)}>{#snippet tail()}<Sign n="dots" />{/snippet}</Cell>{/each}
      </Cells>
    {/if}
    {#if s || u}
      <DetailRow to="requests/music" own={[ownSpeed(s), s && ownTries(u)]} />
      <Cells>
        {#if s}<Cell n="trash" tone="kill" title={t('{name} entfernen', { name: 'Soulseek' })} onclick={() => void drop('Soulseek')} />{/if}
        {#if u}<Cell n="trash" tone="kill" title={t('{name} entfernen', { name: 'Usenet' })} onclick={() => void drop('Usenet')} />{/if}
      </Cells>
    {/if}

    {#if sheet === 'slskd'}
      <Form
        title={t('Soulseek')}
        ok={s ? (bad.slskd ? t('Nochmal') : t('Speichern')) : t('Verbinden')}
        fields={[
          { key: 'url', label: t('Adresse'), type: 'url', placeholder: 'http://slskd:5030', value: s?.url },
          { key: 'key', label: t('API-Schlüssel'), type: 'password', placeholder: s ? '••••••••••••' : undefined, may: !!s },
          { key: 'dir', label: t('Download-Ordner von slskd'), placeholder: '/downloads', value: s?.downloadsDir }
        ]}
        save={slskdWay}
        close={() => (sheet = null)}
      />
    {:else if sheet === 'usenet'}
      <Form
        title={t('Usenet')}
        ok={t('Verbinden')}
        fields={[
          { key: 'prowlarr', label: t('Adresse von Prowlarr'), type: 'url', placeholder: 'http://prowlarr:9696' },
          { key: 'prowlarrKey', label: t('API-Schlüssel von Prowlarr'), type: 'password' },
          { key: 'sab', label: t('Adresse von SABnzbd'), type: 'url', placeholder: 'http://sabnzbd:8080' },
          { key: 'sabKey', label: t('API-Schlüssel von SABnzbd'), type: 'password' },
          { key: 'dir', label: t('Download-Ordner von SABnzbd'), placeholder: '/downloads' },
          { key: 'category', label: t('Kategorie in SABnzbd'), placeholder: 'music', may: true }
        ]}
        save={usenetWay}
        close={() => (sheet = null)}
      />
    {:else if sheet === 'prowlarr' && u}
      <Form
        title={t('Prowlarr')}
        ok={bad.prowlarr ? t('Nochmal') : t('Speichern')}
        fields={[
          { key: 'url', label: t('Adresse'), type: 'url', value: u.prowlarrUrl },
          { key: 'key', label: t('API-Schlüssel'), type: 'password', placeholder: '••••••••••••', may: true }
        ]}
        save={(v) => prowlarrWay(u, v)}
        close={() => (sheet = null)}
      />
    {:else if sheet === 'sab' && u}
      <Form
        title={t('SABnzbd')}
        ok={bad.sab ? t('Nochmal') : t('Speichern')}
        fields={[
          { key: 'url', label: t('Adresse'), type: 'url', value: u.sabUrl },
          { key: 'key', label: t('API-Schlüssel'), type: 'password', placeholder: '••••••••••••', may: true },
          { key: 'dir', label: t('Download-Ordner von SABnzbd'), value: u.completeDir },
          { key: 'category', label: t('Kategorie in SABnzbd'), placeholder: 'music', value: u.category, may: true }
        ]}
        save={(v) => sabWay(u, v)}
        close={() => (sheet = null)}
      />
    {:else if sheet}
      {@const which = sheet}
      <PickSheet title={t('Formate')} list={formatRows()} chosen={which === 'formats-usenet' ? u!.formats : (s ?? u)!.formats} done={(v) => ((sheet = null), void formats(v, which))} />
    {/if}
  {/snippet}
</Wait>
