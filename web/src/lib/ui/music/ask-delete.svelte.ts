import { mount, unmount } from 'svelte';
import { v1 } from '../../api/client';
import { deletionError, deletionWord } from '../../deletions';
import { t } from '../../i18n';
import type { MenuRow } from '../../parts/Menu.svelte';
import { stage } from '../../parts/stage';
import { toast } from '../../parts/toast';
import { features } from '../../state/features.svelte';
import { session } from '../../state/session.svelte';
import AskDeleteSheet from '../../title/AskDeleteSheet.svelte';
import DeletionSheet from '../DeletionSheet.svelte';

// "Löschen anfragen" for music: who may not delete asks an administrator, as on the page of a film. It stands in the menu of a song, an
// album and an artist.

/** Whether this person may ask, by their id; the server holds everybody to it. */
let may = $state<{ of: string; yes: boolean } | null>(null);
/** Found out once for a person, before a menu opens. */
export async function knowAskDelete(): Promise<void> {
  const me = session.user;
  if (!me || me.isAdmin || may?.of === me.id) return;
  may = { of: me.id, yes: false };
  await features.known();
  if (!features.deleteRequests) return;
  const r = await v1.rights().catch(() => null);
  may = { of: me.id, yes: !!r && r.askDelete !== false };
}

/** Opens how an earlier wish stands, or asks. */
async function open(id: string) {
  const now = await v1.deletionOf(id).catch((e: unknown) => void toast(deletionError(e), 'warn'));
  if (!now) return;
  const ask = () => {
    const s = mount(AskDeleteSheet, { target: stage(), props: { item: { id }, done: () => toast(t('Löschen angefragt')), close: () => void unmount(s) } });
  };
  const d = now.request;
  if (!d || d.state === 'withdrawn' || d.state === 'deleted') return ask();
  const s = mount(DeletionSheet, { target: stage(), props: { deletion: d, link: false, again: now.allowed ? ask : undefined, changed: (x) => x && toast(deletionWord(x).text), close: () => void unmount(s) } });
}

export const askDeleteRows = (id: string): MenuRow[] =>
  may?.yes && may.of === session.user?.id && !session.user.isAdmin ? [{ n: 'trash', label: t('Löschen anfragen'), pick: () => void open(id) }] : [];
