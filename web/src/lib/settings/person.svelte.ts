// The one person the settings are open for: loaded once for all their pages, every change saved alone.
import { admin, type AdminLibrary, type Person, type PolicyPatch, type WishRights } from '../api/admin';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import type { MusicRightsView } from '../music-rights';
import { features } from '../state/features.svelte';
import { loading, settle, type Load } from '../state/load';
import { changeWhole } from './whole';

/** `rights` only where Swiftly Wish takes the requests and the person is no administrator. */
export type One = { p: Person; zone: string; /** somebody chose it: by hand or with the first hours */ zoneChosen: boolean; libraries: AdminLibrary[]; rights: WishRights | null; /** only where a Lidarr brings music */ music: MusicRightsView | null };

class ThePerson {
  id = '';
  view = $state<Load<One>>(loading);

  async load(id: string) {
    this.id = id;
    this.view = loading;
    const next = await settle(async (): Promise<One> => {
      await features.known();
      const [all, libraries, by] = await Promise.all([admin.people(), admin.libraries(), admin.requests().catch(() => null)]);
      const p = all.users.find((u) => u.id === id);
      if (!p) throw new Error('no such person');
      const rights = by?.source === 'builtin' && !p.isAdmin ? await admin.wishRights(id).catch(() => null) : null;
      const music = features.music && !p.isAdmin ? await admin.musicRights(id).catch(() => null) : null;
      return { p, zone: all.timeZone, zoneChosen: all.timeZoneChosen !== false, libraries, rights, music };
    });
    // Another person was opened meanwhile.
    if (this.id === id) this.view = next;
  }
  /** The person as the server has them now; what is on screen stays when that fails. */
  async again() {
    const all = await admin.people().catch(() => null);
    const p = all?.users.find((u) => u.id === this.id);
    if (p) this.put(p);
  }
  put(part: Partial<Person>) {
    if (this.view.kind === 'ready') this.view = { kind: 'ready', data: { ...this.view.data, p: { ...this.view.data.p, ...part } } };
  }

  /** It shows at once and goes back when the server refuses. */
  async set(patch: PolicyPatch, shown: Partial<Person> = patch as Partial<Person>): Promise<boolean> {
    if (this.view.kind !== 'ready') return false;
    const now = this.view.data.p;
    const was = Object.fromEntries(Object.keys(shown).map((k) => [k, now[k as keyof Person]])) as Partial<Person>;
    this.put(shown);
    try {
      await admin.patchUser(now.id, patch);
      return true;
    } catch {
      this.put(was);
      toast(t('Das hat nicht geklappt'), 'warn');
      return false;
    }
  }
  /** More hours the person may be here. The first of the server bring the zone of this browser along, unless somebody chose one. */
  async addHours(more: Person['accessSchedules'][number]): Promise<boolean> {
    if (this.view.kind !== 'ready') return false;
    const { p, zone, zoneChosen } = this.view.data;
    const accessSchedules = [...p.accessSchedules, more];
    const here = zoneChosen ? undefined : Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (!(await this.set({ accessSchedules, ...(here ? { timeZone: here } : {}) }, { accessSchedules }))) return false;
    if (here && here !== zone) await this.readZone();
    return true;
  }
  /** What the server runs the hours in now. */
  private async readZone() {
    const all = await admin.people().catch(() => null);
    if (all && this.view.kind === 'ready') this.view = { kind: 'ready', data: { ...this.view.data, zone: all.timeZone, zoneChosen: all.timeZoneChosen !== false } };
  }
  /** The rights for requests are one number with the limit beside it: both go together, the limit unchanged. Only the bits flipped here change. */
  async setRights(part: Partial<WishRights>): Promise<boolean> {
    if (this.view.kind !== 'ready' || !this.view.data.rights) return false;
    const was = this.view.data.rights;
    const next = { ...was, ...part };
    const show = (rights: WishRights) => this.view.kind === 'ready' && (this.view = { kind: 'ready', data: { ...this.view.data, rights } });
    show(next);
    const shown = this.view.kind === 'ready' ? this.view.data.rights : null;
    const id = this.id;
    const flipped = was.perm ^ next.perm;
    try {
      await changeWhole(
        () => admin.wishRights(id),
        async (now) => {
          const all = { ...now, ...part, perm: (now.perm ^ flipped) >>> 0 };
          await admin.wishSetRights(id, all.quotaInherit ? { perm: all.perm, quotaInherit: true, askDelete: all.askDelete } : all);
          if (this.id === id && this.view.kind === 'ready' && this.view.data.rights === shown) show(all);
        }
      );
      return true;
    } catch {
      show(was);
      toast(t('Das hat nicht geklappt'), 'warn');
      return false;
    }
  }
  /** As with the films: only the bits flipped here change, and the limit goes along. */
  async setMusic(part: Partial<MusicRightsView>): Promise<boolean> {
    if (this.view.kind !== 'ready' || !this.view.data.music) return false;
    const was = this.view.data.music;
    const show = (music: MusicRightsView) => this.view.kind === 'ready' && (this.view = { kind: 'ready', data: { ...this.view.data, music } });
    const next = { ...was, ...part };
    show(next);
    const id = this.id;
    const flipped = was.perm ^ next.perm;
    try {
      await changeWhole(
        () => admin.musicRights(id),
        async (now) => {
          const all = { ...now, ...part, perm: now.perm ^ flipped };
          await admin.musicSetRights(id, all.quotaInherit ? { perm: all.perm, quotaInherit: true } : { perm: all.perm, quotaInherit: false, quotaAlbums: all.quotaAlbums, quotaDays: all.quotaDays });
        }
      );
      return true;
    } catch {
      if (this.id === id) show(was);
      toast(t('Das hat nicht geklappt'), 'warn');
      return false;
    }
  }
}
export const one = new ThePerson();
