<script lang="ts">
  // The one icon component. Names are the Player apps' own (SF Symbol name like "house", or the asset name like
  // "magnifying-glass"), resolved through icon-map.generated.json to the Lucide outline the apps draw. `lucide` takes a
  // Lucide name directly for the few web-only places the apps have no icon for. Stroke follows the apps' size rule.
  import map from './icon-map.generated.json';
  import { lucideIcons } from './lucide-registry';
  import roles from './icon-roles.generated.json';

  // Sizes are roles (design/tokens.json "icon-size", from the desktop player), never pixels.
  type IconRole = keyof typeof roles;

  type Entry = { lucide?: string; draw?: string; add?: string; fill?: string };
  let { name, lucide, role = 'control', filled = false, class: cls = '' }: { name?: string; lucide?: string; role?: IconRole; filled?: boolean; class?: string } = $props();

  const size = $derived(roles[role]);
  const entry = $derived<Entry | undefined>(name ? (map.icons as Record<string, Entry>)[(map.sf as Record<string, string>)[name] ?? name] : undefined);
  const key = $derived(lucide ?? entry?.lucide);
  const Glyph = $derived(key ? lucideIcons[key] : undefined);
  // 1.9 for 17-33 pt, 2.05 up to 16, 1.75 from 34 (swiftly-ui icons.rs).
  const stroke = $derived(size <= 16 ? map.strokes.small : size >= 34 ? map.strokes.light : map.strokes.regular);
  const style = $derived(`--icon:${size}px;stroke-width:${stroke}`);
  // One more filled path on top of the Lucide outline (the spark in the magnifying glass of Anfragen).
  const extra = $derived(!lucide && entry?.add?.includes('fill="currentColor"') ? /\bd="([^"]+)"/.exec(entry.add)?.[1] : undefined);
  // The lit tab icons, as the apps draw them: filled, with the door and the clapper's stripes left open.
  const LIT: Record<string, { body: string; cut: string; line?: boolean }> = {
    house: { body: 'M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z', cut: 'M11.2 13.6h1.6a1.1 1.1 0 0 1 1.1 1.1V23h-3.8v-8.3a1.1 1.1 0 0 1 1.1-1.1z' },
    clapperboard: { body: 'M20.2 6 3 11l-.9-2.4c-.3-1.1.3-2.2 1.3-2.5l13.5-4c1.1-.3 2.2.3 2.5 1.3zM3 11h18v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z', cut: 'm12.296 3.464 3.02 3.956M6.18 5.276l3.1 3.899M3 11h18', line: true },
  };
  const uid = $props.id();
  const lit = $derived(filled && key ? LIT[key] : undefined);
  const fill = $derived(filled || entry?.fill === 'all' ? 'currentColor' : 'none');
</script>

{#if lit}
  <svg class="icon {cls}" {style} viewBox="0 0 24 24" fill="none" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <mask id="{uid}-cut" maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24"><path d="M0 0h24v24H0z" fill="white" /><path d={lit.cut} fill={lit.line ? 'none' : 'black'} stroke={lit.line ? 'black' : 'none'} stroke-width="1.6" /></mask>
    <path d={lit.body} fill="currentColor" stroke="currentColor" mask="url(#{uid}-cut)" />
  </svg>
{:else if Glyph}
  <Glyph class="icon {cls}" {size} strokeWidth={stroke} {fill} {style} aria-hidden="true">{#if extra}<path d={extra} fill="currentColor" stroke="none" />{/if}</Glyph>
{:else if entry?.draw}
  <svg class="icon {cls}" {style} viewBox="0 0 24 24" {fill} stroke="currentColor" stroke-width={stroke} stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{@html entry.draw}</svg>
{/if}
