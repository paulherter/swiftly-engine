<script lang="ts">
  import type { Snippet } from 'svelte';
  import { lang, t } from '../i18n';
  import { noticeAge } from '../notices';
  import Face from '../parts/Face.svelte';
  import { seasonsText, type AskedLine, type AskedPerson } from '../request-cards';
  import Sign from '../parts/Sign.svelte';
  import { TONES } from '../requests';

  // The look every request has, of a film, a series or music: picture, title, where it stands, who asked and when.
  type Props = { title: string; sub: string; lines: AskedLine[]; people: AskedPerson[]; /** when (Unix ms) */ at: number; progress?: number; /** why it did not come */ note?: string; href?: string; onclick?: () => void; /** it lies on a card that holds more than this */ bare?: boolean; /** covers and artists */ square?: boolean; /** a wish to delete: the bin stands where the dot does, and the card is a button */ bin?: boolean; picture: Snippet };
  let { title, sub, lines, people, at, progress = 0, note = '', href, onclick, bare = false, square = false, bin = false, picture }: Props = $props();
  const age = $derived(noticeAge(at, Date.now(), t, lang));
  const when = $derived(people.length ? age : age.charAt(0).toUpperCase() + age.slice(1));
  const said = $derived([title, ...lines.map((l) => [l.text, seasonsText(l.seasons)].filter(Boolean).join(' ')), people.map((p) => p.name).join(', '), age].filter(Boolean).join(', '));
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<svelte:element this={href ? 'a' : bin ? 'button' : 'div'} class="tile asked" class:s-card={!bare} class:s-c={!bare} class:bare {href} type={bin ? 'button' : undefined} aria-haspopup={bin ? 'dialog' : undefined} role={href || bin ? undefined : 'group'} aria-label={said} {onclick}>
  <span class="pic s-c" class:square>
    {@render picture()}
    {#if progress}<span class="bar"><i style="transform: scaleX({progress / 100})"></i></span>{/if}
  </span>
  <span class="tx">
    <b class:one={lines.length > 2}>{title}</b>
    <small>{sub}</small>
    <span class="lines">
      {#each lines.slice(0, 3) as l (`${l.text} ${l.tone} ${l.seasons}`)}
        <small class="line">{#if bin}<span class="bin" style:--dot={TONES[l.tone]}><Sign n="trash" s={14} /></span>{:else}<i style:--dot={TONES[l.tone]}></i>{/if}{#if bin}<span class="whole">{[seasonsText(l.seasons), l.text].filter(Boolean).join(' · ')}</span>{:else if l.seasons.length}<span class="cut">{seasonsText(l.seasons)}</span><span>· {l.text}</span>{:else}<span class="cut">{l.text}</span>{/if}</small>
      {/each}
      {#if note}<small>{note}</small>{/if}
    </span>
    <small class="who">
      {#if people.length}<span class="faces">{#each people.slice(0, 3) as p (p.id)}<Face name={p.name} id={p.id} picture={p.picture} size={20} />{/each}</span><span class="cut">{people[0]!.name}</span><span>{people.length > 1 ? `+${people.length - 1} ` : ''}· {when}</span>{:else}{when}{/if}
    </small>
  </span>
</svelte:element>

<style>
  .asked {
    --r: var(--r-l);

    display: flex;
    gap: var(--p-12);
    text-align: left;
    padding: var(--p-8) var(--p-12) var(--p-8) var(--p-8);
  }

  /* On a card that holds more than this the room around it is the card's. */
  .bare {
    padding: 0;
  }

  .pic {
    --r: var(--r-s);

    flex: none;
    align-self: flex-start;
    width: var(--p-88);
    background: var(--color-surface-raised) center / cover;
  }

  .square {
    aspect-ratio: 1;
    background: none;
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

  .bin {
    flex: none;
    display: flex;
    color: var(--dot);
  }

  /* What is asked for here is the deletion: that word is never cut. */
  .whole {
    min-width: 0;
    white-space: normal;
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

    .asked:not(.bare):hover {
      background: var(--color-surface-control);
    }
  }
</style>
