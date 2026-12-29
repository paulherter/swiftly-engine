<script lang="ts">
  // "Titel erkennen": tracks with missing or poor tags are identified by their sound (AcoustID) at night. Sure matches are used, unsure ones wait here for one click.
  import { onMount } from 'svelte';
  import { admin, type AcoustStatus, type AcoustUnsure } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import { settle, loading, type Load } from '#lib/state/load';
  import StateView from '#lib/ui/StateView.svelte';
  import { t } from '#lib/i18n';

  let view = $state<Load<{ status: AcoustStatus; unsure: AcoustUnsure[] }>>(loading);
  let key = $state('');
  let busy = $state(false);
  let rowBusy = $state<Record<string, boolean>>({});
  let msg = $state<{ bad: boolean; text: string } | null>(null);

  async function fetchAll() {
    const [status, unsure] = await Promise.all([admin.acoustid(), admin.acoustidUnsure()]);
    return { status, unsure };
  }
  async function load() {
    view = loading;
    view = await settle(fetchAll);
  }
  async function refresh() {
    view = await settle(fetchAll);
  }
  onMount(() => void load());

  async function save(ev: SubmitEvent) {
    ev.preventDefault();
    if (busy) return;
    if (!key.trim()) return void (msg = { bad: true, text: t('Trag den Schlüssel ein.') });
    busy = true;
    try {
      await admin.acoustidKey(key.trim());
      key = '';
      msg = { bad: false, text: t('Gespeichert') };
      await refresh();
    } catch (e) {
      msg = { bad: true, text: errorText(e) };
    }
    busy = false;
  }

  async function accept(id: string) {
    if (rowBusy[id]) return;
    rowBusy[id] = true;
    msg = null;
    try {
      await admin.acoustidAccept(id);
      await refresh();
    } catch (e) {
      msg = { bad: true, text: errorText(e) };
    }
    rowBusy[id] = false;
  }

  const percent = (s: number) => `${Math.round(s * 100)} %`;
</script>

<h2 class="ad-sec">{t('Titel erkennen')}</h2>
{#if view.kind !== 'ready'}
  <StateView state={view} retry={load}>
    {#snippet skeleton()}<div class="ad-group"><div class="ad-skel"></div></div>{/snippet}
  </StateView>
{:else}
  {@const st = view.data.status}
  <div class="ad-in">
    <form class="ad-group mf" onsubmit={save}>
      <div class="mf-ev">
        <span><b>{st.keySet ? t('Schlüssel gespeichert') : t('Aus, es fehlt der Schlüssel')}</b></span>
      </div>
      <label class="mf-field"><span>{t('AcoustID-Schlüssel')}</span>
        <input type="password" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder={st.keySet ? t('Leer lassen, um den alten zu behalten') : t('AcoustID-Schlüssel')} bind:value={key} oninput={() => (msg = null)} />
      </label>
      <p class="mf-msg" class:ad-err={msg?.bad} role="status">{msg?.text ?? ''}</p>
      <div class="mf-acts">
        <button class="ad-btn primary" type="submit" disabled={busy}>{t('Speichern')}</button>
      </div>
    </form>
    {#if !st.keySet}
      <p class="ad-foot">{t('Einen kostenlosen Schlüssel gibt es auf acoustid.org: dort anmelden und eine neue Anwendung eintragen.')}</p>
    {:else if !st.fingerprintsPossible}
      <p class="ad-foot ad-err" role="alert">{t('Dieses ffmpeg kann keine Hörproben erkennen, die Erkennung bleibt aus.')}</p>
    {:else if st.problem === 'bad_key'}
      <p class="ad-foot ad-err" role="alert">{t('AcoustID lehnt den Schlüssel ab. Prüf ihn auf acoustid.org.')}</p>
    {:else if st.problem === 'unreachable'}
      <p class="ad-foot ad-err" role="alert">{t('AcoustID antwortet nicht. Es klappt in der nächsten Nacht wieder.')}</p>
    {:else}
      <p class="ad-foot">{t('Nachts erkannt: {n}. Unsicher: {m}.', { n: st.matched, m: st.unsure })}</p>
    {/if}
    {#if view.data.unsure.length > 0}
      <h2 class="ad-sec">{t('Unsicher')}</h2>
      <div class="ad-group">
        {#each view.data.unsure as u (u.fileId)}
          <div class="ad-row two wrap">
            <div class="tx">
              <b class="ad-wrap">{u.title} · {u.artist}</b>
              <span class="ad-wrap">{u.album ? `${u.album} · ` : ''}{u.fileName} · {percent(u.score)}</span>
            </div>
            <div class="ra">
              <button class="ad-btn" aria-label={t('{name} stimmt', { name: u.title })} disabled={rowBusy[u.fileId]} onclick={() => accept(u.fileId)}>{t('Das stimmt')}</button>
            </div>
          </div>
        {/each}
      </div>
      <p class="ad-foot">{t('Das sind Vorschläge, bei denen AcoustID nicht sicher genug ist. „Das stimmt“ nimmt die Kennung dazu. Die Datei bleibt unverändert.')}</p>
    {/if}
  </div>
{/if}
