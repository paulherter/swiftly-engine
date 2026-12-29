<script lang="ts">
  import type { CastLine, PersonLine } from '../api/identify';
  import Btn from '../parts/Btn.svelte';
  import Field from '../parts/Field.svelte';
  import Sign from '../parts/Sign.svelte';
  import type { MenuRow } from '../parts/Menu.svelte';
  import { openMenu } from '../parts/menu';
  import { t } from '../i18n';

  // Cast and crew: add, remove, move up or down. `lines` carries a local key so a row keeps its fields while it moves.
  let { lines, change }: { lines: CastLine[]; change: (next: CastLine[]) => void } = $props();
  let next = 1_000_000;

  const kinds: [PersonLine['kind'], () => string][] = [
    ['actor', () => t('Schauspieler')],
    ['guest', () => t('Gastrolle')],
    ['director', () => t('Regie')],
    ['writer', () => t('Drehbuch')],
    ['producer', () => t('Produktion')]
  ];
  const kindName = (k: PersonLine['kind']) => kinds.find(([x]) => x === k)?.[1]() ?? k;
  const set = (i: number, patch: Partial<PersonLine>) => change(lines.map((l, n) => (n === i ? { ...l, ...patch } : l)));
  function move(i: number, by: -1 | 1) {
    const out = [...lines];
    [out[i], out[i + by]] = [out[i + by], out[i]];
    change(out);
  }
  const add = () => change([...lines, { key: next++, name: '', kind: 'actor' }]);
  const pickKind = (b: HTMLElement, i: number) => openMenu(b, { title: t('Aufgabe'), rows: kinds.map(([k, label]) => ({ label: label(), on: lines[i].kind === k, pick: () => set(i, { kind: k }) })) });
  function more(b: HTMLElement, i: number) {
    const rows: (MenuRow | false)[] = [
      i > 0 && { n: 'up', label: t('Nach oben'), pick: () => move(i, -1) },
      i < lines.length - 1 && { n: 'down', label: t('Nach unten'), pick: () => move(i, 1) },
      { n: 'minus', label: t('Entfernen'), pick: () => change(lines.filter((_, n) => n !== i)) }
    ];
    openMenu(b, { title: lines[i].name || t('Person'), rows: rows.filter((r): r is MenuRow => !!r) });
  }
</script>

{#each lines as l, i (l.key)}
  <div class="who" role="group" aria-label={l.name || t('Person')}>
    <Field label={t('Name')} maxlength={200} autocomplete="off" value={l.name} oninput={(e) => set(i, { name: e.currentTarget.value })} />
    <button type="button" class="s-b" aria-label={t('Mehr')} aria-haspopup="menu" onclick={(e) => more(e.currentTarget, i)}><Sign n="dots" /></button>
    <button type="button" class="s-field s-c kind" aria-label="{t('Aufgabe')}: {kindName(l.kind)}" aria-haspopup="menu" onclick={(e) => pickKind(e.currentTarget, i)}><span>{kindName(l.kind)}</span><Sign n="updown" s={14} /></button>
    <Field label={t('Rolle')} maxlength={200} autocomplete="off" value={l.role ?? ''} oninput={(e) => set(i, { role: e.currentTarget.value })} />
  </div>
{/each}
<Btn kind="word" n="plus" onclick={add}>{t('Person hinzufügen')}</Btn>

<style>
  .who {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) var(--p-44);
    gap: var(--p-8);
    margin-bottom: var(--p-16);
  }

  .who > :global(:first-child) {
    grid-column: 1 / 3;
  }

  .who > :global(:last-child) {
    grid-column: 2 / 4;
  }

  .s-b {
    --s: var(--p-20);

    align-self: center;
    color: var(--color-text-secondary);
  }

  .kind {
    justify-content: space-between;
    cursor: pointer;
  }

  .kind span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
