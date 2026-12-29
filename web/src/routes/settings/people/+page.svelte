<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, type Person } from '#lib/api/admin';
  import { errorText } from '#lib/api/error-text';
  import type { Invite } from '#lib/api/invite';
  import { t } from '#lib/i18n';
  import Cell from '#lib/parts/Cell.svelte';
  import Cells from '#lib/parts/Cells.svelte';
  import Face from '#lib/parts/Face.svelte';
  import Form from '#lib/settings/Form.svelte';
  import InviteSheet from '#lib/settings/InviteSheet.svelte';
  import { href } from '#lib/settings/pages';
  import { isLocked } from '#lib/settings/person-rules';
  import { personLine } from '#lib/settings/person-line';
  import { place } from '#lib/settings/place.svelte';
  import Wait from '#lib/settings/Wait.svelte';
  import { settle, loading, type Load } from '#lib/state/load';

  let view = $state<Load<Person[]>>(loading);
  let inviting = $state(false);
  let invite = $state<Invite | null>(null);
  async function load() {
    view = loading;
    await fresh();
  }
  async function fresh() {
    view = await settle(() => admin.users());
    if (view.kind === 'ready') place.values.people = String(view.data.length);
  }
  onMount(() => void load());

  // A new person gets no password: the link lets them choose their own.
  let made: { id: string; name: string } | null = null; // created, but the link did not come: a second try only asks for the link
  async function create(v: Record<string, string>) {
    const name = v.name.trim();
    try {
      if (made?.name !== name) made = { id: (await admin.createUser(name)).id, name };
      invite = (await admin.createInvites([made.id]))[0];
      made = null;
    } catch (e) {
      return made ? t('Die Person ist angelegt, der Link nicht. Versuch es noch mal.') : errorText(e);
    } finally {
      void fresh();
    }
  }
</script>

<Wait {view} again={() => void load()}>
  {#snippet children(all)}
    <Cells>
      {#each all as p (p.id)}
        <Cell title={p.name} sub={personLine(p)} badSub={isLocked(p)} end="go" href={href(`people/${p.id}`)}>
          {#snippet head()}<Face name={p.name} id={p.id} picture={p.hasAvatar} size={32} />{/snippet}
        </Cell>
      {/each}
      <Cell n="plus" tone="add" title={t('Person einladen')} verb={t('Einladen')} onclick={() => (inviting = true)} />
    </Cells>
  {/snippet}
</Wait>
{#if inviting}<Form title={t('Person einladen')} ok={t('Einladen')} fields={[{ key: 'name', label: t('Name') }]} save={create} close={() => (inviting = false)} />{/if}
{#if invite && !inviting}<InviteSheet {invite} close={() => (invite = null)} />{/if}
