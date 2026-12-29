<script lang="ts">
  // One rule. It is saved with every change, as soon as it has a condition and something it changes.
  import { replaceState } from '$app/navigation';
  import { goto } from '#lib/settings/go';
  import { here } from '#lib/settings/here.svelte';
  import { onMount } from 'svelte';
  import { admin, type OverrideRule } from '#lib/api/admin';
  import { t } from '#lib/i18n';
  import { ask } from '#lib/parts/ask';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import { toast } from '#lib/parts/toast';
  import { arr } from '#lib/settings/arr.svelte';
  import { folderChoices, idChoices, namesOf, tagRows } from '#lib/settings/arr-rules';
  import Choice from '#lib/settings/Choice.svelte';
  import Form from '#lib/settings/Form.svelte';
  import { href } from '#lib/settings/pages';
  import PickSheet from '#lib/settings/PickSheet.svelte';
  import { place } from '#lib/settings/place.svelte';
  import { genreRows, isWhole, keywordsOf, languageRows, newRule, serviceOf } from '#lib/settings/rule-rules';
  import Wait from '#lib/settings/Wait.svelte';
  import { loading, settle, type Load } from '#lib/state/load';

  const id = here.at?.params.id ?? '';
  type Data = { rule: OverrideRule; all: OverrideRule[]; people: [string, string][] };
  let view = $state<Load<Data>>(loading);
  let sheet = $state<'name' | 'keywords' | 'users' | 'genres' | 'languages' | 'tags' | null>(null);
  /** what is on screen is what the server has */
  let kept = $state(id !== 'new');
  async function load() {
    view = loading;
    view = await settle(async () => {
      const [all, users] = await Promise.all([admin.wishOverrides(), admin.users()]);
      const rule = id === 'new' ? newRule(all.length + 1) : all.find((r) => r.id === id);
      if (!rule) throw new Error('no such rule');
      return { rule, all, people: users.map((p): [string, string] => [p.id, p.name]) };
    });
    if (arr.view.kind !== 'ready') await arr.load();
  }
  onMount(() => void load());
  $effect(() => {
    if (view.kind === 'ready') place.title = view.data.rule.name;
  });

  // The choices come from the connection such a request goes to.
  const from = $derived(view.kind === 'ready' ? serviceOf(view.data.rule, arr.all) : undefined);
  const lists = $derived(from ? (arr.probes[from.id]?.lists ?? null) : null);
  $effect(() => {
    if (from) void arr.test(from.id);
  });

  const failed = () => toast(t('Das hat nicht geklappt'), 'warn');
  /** One save after the other, each with the rule as it is by then: the first one brings the id. */
  let last: Promise<unknown> = Promise.resolve();
  function put(part: Partial<OverrideRule>) {
    if (view.kind !== 'ready') return;
    view = { kind: 'ready', data: { ...view.data, rule: { ...view.data.rule, ...part } } };
    kept = false;
    last = last.then(save);
  }
  async function save() {
    if (view.kind !== 'ready' || kept || !isWhole(view.data.rule)) return;
    const { all, rule } = view.data;
    try {
      const next = await admin.wishSetOverrides(rule.id ? all.map((r) => (r.id === rule.id ? rule : r)) : [...all, rule]);
      kept = view.data.rule === rule;
      view = { kind: 'ready', data: { ...view.data, all: next, rule: rule.id ? view.data.rule : { ...view.data.rule, id: next.at(-1)?.id } } };
      // The address names the rule from now on: a reload shows it again and does not begin another one.
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      if (!rule.id) replaceState(href(`requests/rules/${view.data.rule.id}`), { same: here.at?.key });
    } catch {
      failed();
    }
  }
  async function reorder(all: OverrideRule[], back: boolean) {
    if (view.kind !== 'ready') return;
    try {
      const next = await admin.wishSetOverrides(all);
      if (view.kind === 'ready') view = { kind: 'ready', data: { ...view.data, all: next } };
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      if (back) void goto(href('requests/rules'), { replace: true });
    } catch {
      failed();
    }
  }
  const move = (d: Data, by: -1 | 1) => {
    const at = d.all.findIndex((r) => r.id === d.rule.id);
    const all = [...d.all];
    [all[at], all[at + by]] = [all[at + by], all[at]];
    void reorder(all, false);
  };
  async function drop(d: Data) {
    if (await ask(t('„{name}“ löschen?', { name: d.rule.name }), t('Löschen'), { text: t('Bestehende Anfragen bleiben, wie sie sind.') })) await reorder(d.all.filter((r) => r.id !== d.rule.id), true);
  }
  const few = <V,>(rows: [V, string][], chosen: V[]) => (chosen.length ? namesOf(rows, chosen) : t('Egal'));
  const KINDS: ['movie' | 'tv', string][] = [['movie', t('Filme')], ['tv', t('Serien')]];
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(d)}
    {@const r = d.rule}
    {@const at = d.all.findIndex((x) => x.id && x.id === r.id)}
    {@const same = t('Nicht ändern')}
    <Cells foot={isWhole(r) ? undefined : t('Noch nicht gesichert')}>
      <Cell n="check" title={t('Eingeschaltet')} on={r.enabled} onclick={() => put({ enabled: !r.enabled })} />
      <Cell n="pencil" title={t('Name')} value={r.name} end="go" onclick={() => (sheet = 'name')} />
      <Choice n="film2" title={t('Für')} list={KINDS} value={r.kind ?? 'movie'} change={(k) => put({ kind: k, profileId: null, rootFolder: null, tags: [] })} />
    </Cells>
    <Cells title={t('Wenn')}>
      <Cell n="people" title={t('Person')} value={few(d.people, r.users)} end="menu" onclick={() => (sheet = 'users')} />
      <Cell n="film" title={t('Genre')} value={few(genreRows(r.kind, r.genres), r.genres)} end="menu" onclick={() => (sheet = 'genres')} />
      <Cell n="globe" title={t('Originalsprache')} value={few(languageRows(r.languages), r.languages)} end="menu" onclick={() => (sheet = 'languages')} />
      <Cell n="tag" title={t('Stichwörter')} value={r.keywords.length ? r.keywords.join(', ') : t('Egal')} end="go" onclick={() => (sheet = 'keywords')} />
    </Cells>
    <Cells title={t('Dann')}>
      <Choice n="sliders" title={t('Qualitätsprofil')} list={idChoices(lists?.profiles, r.profileId, same)} value={r.profileId ?? null} disabled={!lists} change={(v) => put({ profileId: v })} />
      <Choice n="folder" title={t('Zielordner')} list={folderChoices(lists?.rootFolders, r.rootFolder, same)} value={r.rootFolder ?? null} disabled={!lists} change={(v) => put({ rootFolder: v })} />
      <Cell n="tag" title={t('Tags')} value={r.tags.length ? namesOf(tagRows(lists), r.tags) : same} end="menu" disabled={!lists?.tags.length} onclick={() => (sheet = 'tags')} />
    </Cells>
    {#if at >= 0}
      <Cells>
        {#if at > 0}<Cell n="up" title={t('Nach oben')} onclick={() => move(d, -1)} />{/if}
        {#if at < d.all.length - 1}<Cell n="down" title={t('Nach unten')} onclick={() => move(d, 1)} />{/if}
        <Cell n="trash" tone="kill" title={t('Regel löschen')} verb={t('Löschen')} onclick={() => void drop(d)} />
      </Cells>
    {/if}

    {#if sheet === 'name'}
      <Form title={t('Name')} ok={t('Speichern')} fields={[{ key: 'name', label: t('Name'), value: r.name, max: 80 }]} save={async (v) => put({ name: v.name.trim() })} close={() => (sheet = null)} />
    {:else if sheet === 'keywords'}
      <Form
        title={t('Stichwörter')}
        ok={t('Speichern')}
        fields={[{ key: 'k', label: t('Nummern von TMDB'), value: r.keywords.join(', '), placeholder: '210024', may: true }]}
        save={async (v) => {
          const k = keywordsOf(v.k);
          if (!k) return t('Stichwörter sind Zahlen von TMDB, durch Komma getrennt.');
          put({ keywords: k });
        }}
        close={() => (sheet = null)}
      />
    {:else if sheet === 'users'}
      <PickSheet title={t('Person')} list={d.people} chosen={r.users} done={(v) => ((sheet = null), v.join() !== r.users.join() && put({ users: v }))} />
    {:else if sheet === 'genres'}
      <PickSheet title={t('Genre')} list={genreRows(r.kind, r.genres)} chosen={r.genres} done={(v) => ((sheet = null), v.join() !== r.genres.join() && put({ genres: v }))} />
    {:else if sheet === 'languages'}
      <PickSheet title={t('Originalsprache')} list={languageRows(r.languages)} chosen={r.languages} done={(v) => ((sheet = null), v.join() !== r.languages.join() && put({ languages: v }))} />
    {:else if sheet === 'tags'}
      <PickSheet title={t('Tags')} list={tagRows(lists)} chosen={r.tags} done={(v) => ((sheet = null), v.join() !== r.tags.join() && put({ tags: v }))} />
    {/if}
  {/snippet}
</Wait>
