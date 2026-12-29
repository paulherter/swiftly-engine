<script lang="ts" module>
  // The signs of the Mac app (its own outlines, box 112 x 112), by the names of the draft. A name ending in F is the filled twin.
  import signs from './signs.generated.json';
  export type SignName = keyof typeof signs;
</script>

<script lang="ts">
  // `s`: the size in points, one of the --p-N steps. Without it the part around it sets --s (parts.css), else 22.
  // `ten`: the 10 inside the arrows of "10 Sekunden zurück/vor".
  let { n, s, ten = false, class: cls = '' }: { n: SignName; s?: number; ten?: boolean; class?: string } = $props();
</script>

<svg class="s-g {cls}" style={s ? `--s: var(--p-${s})` : undefined} viewBox="1594 1034.8 112 112" aria-hidden="true"
  ><path fill-rule={n === 'right' || n === 'down' || n === 'left' ? 'nonzero' : 'evenodd'} d={signs[n]} />{#if ten}<path class="ten" d={signs.ten} />{/if}</svg
>
