import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import type { DeleteAnswer, DeleteFile, Deletion, DeletePart, DeletePreview, Item } from '../api/types';
import { t } from '../i18n';
import { toast } from '../parts/toast';
import { news } from '../state/library-news.svelte';
import { aboutPicked, blocked, brokeByChange, brokeOff, filesOf, goneText, isChange, NO_LIST, openFiles, pickedAfterChange, refusal, stillPicked, usable, type About } from './delete-rules';

/** One state of the window. `running`: the server is deleting this title, for whomever; `stuck`: nothing can be ticked and why; `left`: the library has nothing of it any more, but a file that may be the
 * title still lies there; `gone`: the title is no longer in the library. */
export type RemovalView =
  | { kind: 'loading' }
  | { kind: 'running' }
  | { kind: 'stuck'; text: string; retry: boolean; parts?: DeletePart[] }
  | { kind: 'choose'; data: DeletePreview; problem: string }
  | { kind: 'sending'; data: DeletePreview }
  | { kind: 'done'; data: DeletePreview; answer: DeleteAnswer }
  | { kind: 'left' }
  | { kind: 'gone' };

type Api = Pick<typeof v1, 'deletePreview' | 'deleteTitle'>;
type Pick1 = (d: DeletePreview) => string[];
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
/** How often the server is asked again when it did not answer. While it deletes it is asked until it is through. */
const TRIES = 5;
/** Reasons that can be over in a moment: looking again is offered. */
const PASSING = ['service_silent', 'service_key', NO_LIST];

/** Deleting one title, from the first look to the answer. It lives on while its window is closed: the server goes on, too. */
export class Removal {
  view = $state.raw<RemovalView>({ kind: 'loading' });
  picked = $state.raw<string[]>([]);
  /** The files that were ticked one by one. They count for the list in sight only and never outlive it. */
  ticked = $state.raw<string[]>([]);
  /** Why the list was read again: something changed, or no answer came and nobody knows what happened. */
  note = $state<'' | 'changed' | 'lost'>('');
  /** What changed, when the server names the file. */
  changed = $state('');
  /** A delete that broke off, with the list the person saw then. */
  broke = $state.raw<{ data: DeletePreview; answer: DeleteAnswer } | null>(null);
  /** The button does the same as before; ticking something else makes it a new deed. */
  repeat = $state(false);
  /** Counts up whenever files may have gone: the page behind asks again. */
  rev = $state(0);
  /** The window is open. */
  seen = true;
  /** What is ticked once the list is here. */
  #pick: Pick1;
  /** Counts up when it is opened from something else: what broke off before says nothing about that. */
  #aim = 0;
  #anew = false;
  #turn = 0;
  constructor(
    public item: Pick<Item, 'id' | 'title' | 'kind'>,
    private api: Api = v1,
    private pause = 4000,
    /** what it is opened from: ticked at first */ private about: About = {}
  ) {
    this.#pick = (d) => aboutPicked(d, about);
  }

  get busy(): boolean {
    return this.view.kind === 'sending';
  }
  /** The entries of the chosen parts that need a tick. */
  get open(): DeleteFile[] {
    return this.view.kind === 'choose' || this.view.kind === 'sending' ? openFiles(this.#chosen(this.view.data)) : [];
  }
  /** Those still without one: until there are none, nothing is sent. */
  get missing(): DeleteFile[] {
    return this.open.filter((f) => !this.ticked.includes(f.id));
  }
  /** Ticks files, or takes the ticks back; only what is in sight can have one. */
  confirm(ticked: string[]) {
    if (this.view.kind !== 'choose') return;
    this.ticked = this.open.map((f) => f.id).filter((id) => ticked.includes(id));
  }
  choose(picked: string[]) {
    if (this.view.kind !== 'choose') return;
    this.picked = picked;
    this.confirm(this.ticked);
    this.repeat = false;
    if (this.view.problem) this.view = { ...this.view, problem: '' };
  }

  /** Reads what is there. With the window closed it asks once and no more. */
  look = async (tries = 1): Promise<void> => {
    const mine = ++this.#turn;
    this.view = { kind: 'loading' };
    this.ticked = [];
    let ran = false;
    for (;;) {
      try {
        const data = usable(await this.api.deletePreview(this.item.id));
        if (mine !== this.#turn) return;
        if (data.running) {
          ran = true;
          tries = TRIES;
          this.view = { kind: 'running' };
        } else {
          if (ran) this.rev++;
          const text = blocked(data);
          this.picked = text ? [] : this.#pick(data);
          this.repeat = !!this.broke && !this.#anew && this.picked.length > 0;
          this.view = text ? { kind: 'stuck', text, retry: this.note !== '' || !!this.broke || PASSING.includes(data.code ?? ''), parts: data.parts } : { kind: 'choose', data, problem: '' };
          return;
        }
      } catch (e) {
        if (mine !== this.#turn) return;
        if (status(e) === 404) return this.#vanished();
        if (!noAnswer(e) || --tries < 1) {
          this.view = { kind: 'stuck', text: refusal(e), retry: status(e) !== 403 };
          return;
        }
      }
      await wait(this.pause);
      if (!this.seen || mine !== this.#turn) return;
    }
  };

  async send(): Promise<void> {
    if (this.view.kind !== 'choose' || !this.picked.length || this.missing.length) return;
    const data = this.view.data;
    const picked = this.picked;
    const aim = this.#aim;
    this.#anew = false;
    const files = filesOf(this.#chosen(data)).map((f) => f.id);
    this.view = { kind: 'sending', data };
    this.note = '';
    this.changed = '';
    this.broke = null;
    let answer: DeleteAnswer;
    try {
      answer = await this.api.deleteTitle(this.item.id, data.fingerprint, picked, files);
    } catch (e) {
      return this.#refused(e, data, picked, aim);
    }
    this.rev++;
    // Not done is not gone, whatever the library knows of it.
    if (answer.itemGone && answer.done) news.drop([this.item.id]);
    if (answer.done) {
      this.view = { kind: 'done', data, answer };
      if (!this.seen) this.finish();
      return;
    }
    this.broke = { data, answer };
    this.#tell(brokeOff(answer));
    this.#next(aim, (d) => (brokeByChange(answer) ? pickedAfterChange(data, d, picked) : stillPicked(d, picked)));
    await this.look();
  }
  #refused(e: unknown, data: DeletePreview, picked: string[], aim: number): Promise<void> | void {
    if (status(e) === 404) return this.#vanished();
    const code = e instanceof ApiError ? e.code : '';
    if (isChange(code) || code === 'delete_running') {
      this.#tell(refusal(e));
      if (isChange(code)) this.note = 'changed';
      if (code !== 'delete_changed' && isChange(code)) this.changed = refusal(e);
      this.#next(aim, (d) => pickedAfterChange(data, d, picked));
      return this.look();
    }
    // Without a clear answer nobody knows how far it came: look again.
    if (noAnswer(e)) {
      this.note = 'lost';
      this.rev++;
      this.#tell(t('Keine Antwort. Es ist nicht klar, was gelöscht ist.'));
      this.#next(aim, (d) => stillPicked(d, picked));
      return this.look(TRIES);
    }
    const problem = refusal(e);
    this.#tell(problem);
    this.repeat = aim === this.#aim;
    if (!this.repeat) this.picked = this.#pick(data);
    this.view = status(e) === 403 ? { kind: 'stuck', text: problem, retry: false } : { kind: 'choose', data, problem };
  }

  /** Says that it is gone and forgets about it. */
  finish = () => {
    if (this.view.kind === 'done') void toast(goneText(this.view.data, this.view.answer));
    this.#forget();
  };
  /** What is ticked next time, unless the window was opened from something else meanwhile. */
  #next(aim: number, pick: Pick1) {
    if (aim === this.#aim) this.#pick = pick;
  }
  /** The window is open again: what was left half way is looked at anew. From another season, or a request in another quality, the
   * report stays, but that one is ticked. */
  back(about: About = {}) {
    this.seen = true;
    if ((about.season !== undefined || about.is4k !== undefined) && (about.season !== this.about.season || about.is4k !== this.about.is4k)) {
      this.about = about;
      this.#aim++;
      this.#anew = true;
      this.#pick = (d) => aboutPicked(d, about);
    }
    if (this.view.kind !== 'sending') void this.look(this.note === 'lost' ? TRIES : 1);
  }
  /** The window closed. Only a delete that runs or did not end well is kept for the next time. */
  left() {
    this.seen = false;
    if (!this.busy && !this.broke && this.note !== 'lost') this.#forget();
  }
  #chosen(d: DeletePreview): DeletePart[] {
    return d.parts.filter((p) => p.possible && this.picked.includes(p.id));
  }
  #vanished() {
    this.rev++;
    if (this.broke?.answer.code === 'version_left') {
      this.view = { kind: 'left' };
      return;
    }
    this.view = { kind: 'gone' };
    news.drop([this.item.id]);
    if (!this.seen) this.#forget();
  }
  #forget() {
    if (kept.get(this.item.id) === this) kept.delete(this.item.id);
  }
  #tell(text: string) {
    if (!this.seen) void toast(text, 'warn');
  }
}
const status = (e: unknown): number => (e instanceof ApiError ? e.status : 0);
/** No answer, half an answer, or a server that fell over it. */
const noAnswer = (e: unknown): boolean => !(e instanceof ApiError) || e.kind === 'offline' || e.status >= 500;

const kept = new Map<string, Removal>();
/** The yes to a wish: what was asked for is ticked, and the wish is answered with it. */
export function removalFor(d: Deletion): Removal {
  kept.get(d.itemId)?.left();
  const old = kept.get(d.itemId);
  // One that runs or broke off goes on as it is; the server answers the wish with any delete of the title.
  if (old) return removalOf(old.item);
  const api: Api = { deletePreview: v1.deletePreview, deleteTitle: (_, fingerprint, parts, files) => v1.approveDeletion(d.id, fingerprint, parts, files) };
  const r = new Removal({ id: d.itemId, title: d.title, kind: d.kind === 'tv' ? 'series' : 'movie' }, api, undefined, { seasons: d.seasons });
  kept.set(d.itemId, r);
  void r.look();
  return r;
}
/** The delete of a title: the one that still runs or broke off, else a new one. `about`: what it is opened from. */
export function removalOf(item: Pick<Item, 'id' | 'title' | 'kind'>, about: About = {}): Removal {
  const old = kept.get(item.id);
  if (old) {
    old.back(about);
    return old;
  }
  const r = new Removal(item, undefined, undefined, about);
  kept.set(item.id, r);
  void r.look();
  return r;
}
