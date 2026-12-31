<script lang="ts">
  import { lang, t } from '../i18n';
  import { noticeAge } from '../notices';
  import Face from '../parts/Face.svelte';
  import Sign from '../parts/Sign.svelte';
  import { seasonsText, type AskedCard } from '../request-cards';
  import { kindWord, TONES } from '../requests';
  import { meetOutside, titleHref } from '../title/outside';
  import { poster } from './poster';

  // What was asked for of one title: which seasons, where they stand, who asked and when. It opens the title with the request that needs somebody.
  let { card, names }: { card: AskedCard; /** more than one person asks on this server */ names: boolean } = $props();
  const r = $derived(card.lead);
  const people = $derived(names ? card.people : []);
  const age = $derived(noticeAge(card.at, Date.now(), t, lang));
  const when = $derived(people.length ? age : age.charAt(0).toUpperCase() + age.slice(1));
  const said = $derived([r.title, r.is4k && '4K', ...card.lines.map((l) => [l.text, seasonsText(l.seasons)].filter(Boolean).join(' ')), people.map((p) => p.name).join(', '), age].filter(Boolean).join(', '));
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<a class="tile s-card s-c asked" href={titleHref(r, r.id)} aria-label={said} onclick={() => meetOutside(r)}>
  <span class="pic s-c" use:poster={r.poster}>
    <span class="none"><Sign n={r.kind === 'tv' ? 'tv' : 'film'} s={28} /></span>
    {#if card.progress}<span class="bar"><i style="transform: scaleX({card.progress / 100})"></i></span>{/if}
  </span>
  <span class="tx">
    <b class:one={card.lines.length > 2}>{r.title}</b>
    <small>{[r.year, kindWord(r)].filter(Boolean).join(' · ')}</small>
    <span class="lines">
      {#each card.lines.slice(0, 3) as l (`${l.text} ${l.tone} ${l.seasons}`)}
        <small class="line"><i style:--dot={TONES[l.tone]}></i>{#if l.seasons.length}<span class="cut">{seasonsText(l.seasons)}</span><span>· {l.text}</span>{:else}<span class="cut">{l.text}</span>{/if}</small>
      {/each}
    </span>
    <small class="who">
      {#if people.length}<span class="faces">{#each people.slice(0, 3) as p (p.id)}<Face name={p.name} id={p.id} picture={p.picture} size={20} />{/each}</span><span class="cut">{people[0]!.name}</span><span>{people.length > 1 ? `+${people.length - 1} ` : ''}· {when}</span>{:else}{when}{/if}
    </small>
  </span>
</a>

<style>
  .asked {
    --r: var(--r-l);

    display: flex;
    gap: var(--p-12);
    padding: var(--p-8) var(--p-12) var(--p-8) var(--p-8);
  }

  .pic {
    --r: var(--r-s);

    flex: none;
    align-self: flex-start;
    width: var(--p-88);
    background: var(--color-surface-raised) center / cover;
  }

  .pic:global(.has-art) .none {
    display: none;
  }

  .tx {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    padding: var(--p-4) 0;
  }

  /* Breaks between words only; what does not fit ends in dots. */
  b {
    display: -webkit-box;
    overflow: hidden;
    text-overflow: ellipsis;
    overflow-wrap: normal;
    word-break: normal;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    font-size: var(--p-15);
    font-weight: 600;
    line-height: var(--p-18);
  }

  /* Three states are as high as two and a second line of the title: every card ends with its picture. */
  .one {
    -webkit-line-clamp: 1;
    line-clamp: 1;
  }

  small {
    font-size: var(--p-13);
    line-height: var(--p-16);
    color: var(--color-text-tertiary);
  }

  b + small {
    margin-top: var(--p-2);
  }

  .lines {
    display: grid;
    gap: var(--p-4);
    padding: var(--p-6) 0;
  }

  .line,
  .who {
    display: flex;
    align-items: center;
    gap: var(--p-6);
    min-width: 0;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }

  .line {
    color: var(--color-text-secondary);
  }

  .line i {
    flex: none;
    width: var(--p-6);
    height: var(--p-6);
    border-radius: 50%;
    background: var(--dot);
  }

  .cut {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .cut + span {
    flex: none;
    margin-left: calc(-1 * var(--p-2));
  }

  /* On the lower edge of the picture, however many lines stand above. */
  .who {
    min-height: var(--p-20);
    margin-top: auto;
  }

  .faces {
    flex: none;
    display: flex;
  }

  .faces > :global(* + *) {
    margin-left: calc(-1 * var(--p-6));
    outline: var(--p-2) solid var(--color-surface-group);
  }

  /* Where not both fit, the seasons stay whole: the dot says the state, too. */
  @media (max-width: 759px) {
    .line .cut:not(:last-child) {
      flex: none;
      max-width: 60%;
    }

    .line .cut + span {
      flex: 0 1 auto;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
    }
  }

  @media (hover: hover) {
    .asked {
      transition:
        transform var(--time-press) var(--ease-spring),
        background-color var(--time-quick);
    }

    .asked:hover {
      background: var(--color-surface-control);
    }
  }
</style>
