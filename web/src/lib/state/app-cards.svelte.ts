import { mine } from '../settings/mine.svelte';
import { session } from './session.svelte';

/** The cards that lead to the apps, one in each half. Which ones are closed stands with the account; until it has said so none shows. */
class AppCards {
  #asked = '';
  /** Asked once for each person; `mine` holds the answer. */
  ask() {
    const who = session.user?.id ?? '';
    if (!who || this.#asked === who) return;
    this.#asked = who;
    if (!mine.data) void mine.load();
  }
  shows = (music: boolean): boolean => (music ? mine.data?.musicCardClosed : mine.data?.playerCardClosed) === false;
  close = (music: boolean) => void mine.save(music ? { musicCardClosed: true } : { playerCardClosed: true });
}
export const appCards = new AppCards();
