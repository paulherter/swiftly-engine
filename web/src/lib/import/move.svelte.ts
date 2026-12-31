// A move from an old server as it runs: it goes on while the person looks at other pages, and over a reload.
import { admin } from '../api/admin';
import { v1 } from '../api/client';
import { ApiError } from '../api/core';
import type { ImportReport, LibrariesReport, OldServer, PathMap, Progress, Renamed, SeerrReport } from '../api/import';
import { canTake, mapsOf, typedMaps } from './flow';
import { leftBehind } from './words';
import { isThrough, readKept, readsAgain, seerrThrough, stillToTake, whyMove, whyNot, whyStuck, type From, type Kept, type Phase, type Step } from './move';

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));
/** How often a look asks whether the server is through before the page says that it failed. */
const LOOKS = 60;
const EVERY = 3000;

/** A look after the move no longer names who came without a password: the people here do. */
async function nameWaiting(r: ImportReport): Promise<ImportReport> {
  const waiting = await admin.users().then((all) => all.filter((p) => p.passwordMissing).map((p) => p.name), () => []);
  return waiting.length ? { ...r, users: { ...r.users, reset_required: waiting.length, reset_names: waiting } } : r;
}

export class Move {
  phase = $state<Phase>('form');
  url = $state('');
  /** typed in by the person; only in the memory of this page */
  key = $state('');
  file = $state('');
  images = $state('');
  saved = $state(false);
  /** what is wrong with the address, the key or the file */
  bad = $state('');
  /** The same in a whole sentence. */
  why = $state('');
  message = $state('');
  plan = $state<LibrariesReport | null>(null);
  people = $state<number | null>(null);
  /** who gets another name here */
  renamed = $state<Renamed[]>([]);
  without = $state<string[]>([]);
  typed = $state<Record<string, string>>({});
  /** libraries that have no place here, by name */
  left = $state<string[]>([]);
  report = $state<ImportReport | null>(null);
  seerr = $state<SeerrReport | null>(null);
  /** after a reload the key is gone: the next step waits for it */
  asksKey = $state(false);
  /** where the server is with the old one */
  at = $state<Progress | null>(null);
  /** Ends what only looks when nobody needs it any more. */
  #looks = new AbortController();
  #step: Step = 'run';
  #maps: PathMap[] = [];
  /** Rises when the move is given up: loops of before stop. */
  #turn = 0;
  readonly #place: string;

  constructor(readonly from: From) {
    this.#place = `swiftly.move.${from}`;
    let raw: string | null = null;
    try {
      raw = sessionStorage.getItem(this.#place);
    } catch {
      /* no storage: nothing was kept */
    }
    const k = readKept(raw);
    if (!k) return;
    Object.assign(this, { url: k.url, file: k.file, images: k.images, saved: k.saved, without: k.without });
    this.#maps = k.maps;
    this.left = k.left ?? [];
    this.report = k.report ?? null;
    this.seerr = k.seerr ?? null;
    this.phase = k.phase;
    if (k.phase !== 'done') void this.#goOn(k.phase);
  }

  get ready() {
    return this.saved || !!this.file || (this.url !== '' && this.key !== '');
  }

  #keep(phase: Step | 'done') {
    this.phase = phase;
    if (phase !== 'done') this.#step = phase;
    this.#watch();
    const k: Kept = { phase, url: this.url, file: this.file, images: this.images, saved: this.saved, without: this.without, maps: this.#maps, left: this.left, report: this.report ?? undefined, seerr: this.seerr ?? undefined };
    try {
      sessionStorage.setItem(this.#place, JSON.stringify(k));
    } catch {
      /* no storage: a reload starts at the form */
    }
  }
  /** One look at a time: the one before is ended. */
  #watch() {
    this.#looks.abort();
    this.#looks = new AbortController();
    this.at = null;
  }
  get #watcher() {
    const { signal } = this.#looks;
    return { signal, seen: (p: Progress) => void (signal.aborted || (this.at = p)) };
  }
  #old(dryRun: boolean): OldServer {
    const source = this.from === 'seerr' ? 'jellyfin' : this.from;
    return this.file ? { source, mode: 'file', dbFile: this.file, imagesDir: this.images || undefined, pathMaps: this.#maps, dryRun } : { source, mode: 'api', url: this.url, token: this.key, pathMaps: this.#maps, dryRun };
  }
  #libraries(dryRun: boolean) {
    const typed = typedMaps(this.typed); // a folder somebody typed goes before what an earlier look found
    const found = this.#maps.filter((m) => !typed.some((x) => x.from === m.from));
    return v1.moveLibraries({ ...this.#old(dryRun), pathMaps: [...typed, ...found].slice(0, 32), leaveOut: this.without }, this.#watcher);
  }
  #all = (dryRun: boolean) => v1.move(this.#old(dryRun), this.#watcher);
  #seerr = (dryRun: boolean) => v1.seerrImport(dryRun, this.saved ? undefined : { url: this.url, apiKey: this.key });

  /** Looks what there is; nothing changes yet. */
  async search() {
    if (!this.ready || this.phase === 'search') return;
    const turn = ++this.#turn;
    this.phase = 'search';
    this.#watch();
    this.bad = this.why = '';
    this.people = null;
    this.renamed = [];
    try {
      if (this.from === 'seerr') this.seerr = await this.#seerr(true);
      else {
        this.plan = await this.#libraries(true).catch((e: unknown) => {
          if (e instanceof ApiError && e.kind === 'offline') throw e;
          return null;
        });
        // A server that does not name its libraries still has its people; one that is not there fails here too.
        const count = (r: ImportReport) => turn === this.#turn && Object.assign(this, { people: r.users.in_jellyfin, renamed: r.users.renamed ?? [] });
        if (!this.plan) count(await this.#all(true));
        else void this.#all(true).then(count, () => undefined);
      }
      this.left = this.plan ? leftBehind(this.plan) : [];
      if (turn === this.#turn) this.phase = 'found';
    } catch (e) {
      if (turn !== this.#turn) return;
      this.bad = whyNot(e, this.from, !!this.file);
      this.why = this.file || this.from === 'seerr' ? '' : whyMove(e, this.from, false);
      this.phase = 'form';
    }
  }

  flip = (id: string) => (this.without = this.without.includes(id) ? this.without.filter((x) => x !== id) : [...this.without, id]);

  /** Names the folder of the old server here and looks again. */
  async place(from: string, to: string) {
    this.typed = { ...this.typed, [from]: to };
    this.plan = await this.#libraries(true);
  }

  async take() {
    if (this.phase !== 'found') return;
    if (this.from === 'seerr') return this.#run();
    this.#maps = this.plan ? mapsOf(this.plan) : [];
    if (this.plan && canTake(this.plan)) return this.#take();
    return this.#scan();
  }

  async #take() {
    const turn = ++this.#turn;
    this.#keep('take');
    try {
      this.#maps = mapsOf(await this.#libraries(false));
      if (turn === this.#turn) await this.#scan();
    } catch (e) {
      this.#fail(e, turn);
    }
  }
  async #scan() {
    const turn = ++this.#turn;
    this.#keep('scan');
    try {
      while (await v1.librariesWaiting()) {
        await pause(2000);
        if (turn !== this.#turn) return;
      }
      if (turn === this.#turn && (await this.#hasKey(turn))) await this.#run();
    } catch (e) {
      this.#fail(e, turn);
    }
  }
  async #run() {
    const turn = ++this.#turn;
    this.#keep('run');
    try {
      const r = this.from === 'seerr' ? await this.#seerr(false) : await this.#all(false);
      if (turn === this.#turn) this.#done(r);
    } catch (e) {
      if (this.from === 'seerr' || !readsAgain(e)) return this.#fail(e, turn);
      await pause(2000);
      if (turn === this.#turn) await this.#scan();
    }
  }
  #done(r: ImportReport | SeerrReport) {
    if ('dryRun' in r) this.seerr = r;
    else this.report = r;
    this.key = '';
    this.#keep('done');
  }
  #fail(e: unknown, turn: number) {
    if (turn !== this.#turn) return;
    this.message = whyStuck(e, this.from, !!this.file);
    this.#lost = e instanceof ApiError && e.kind === 'offline';
    this.phase = 'stuck';
  }
  #lost = false;

  async #hasKey(turn: number): Promise<boolean> {
    this.asksKey = !this.ready;
    while (!this.ready) {
      await pause(200);
      if (turn !== this.#turn) return false;
    }
    this.asksKey = false;
    return true;
  }
  /** The server finishes a step it was given, even when nobody waits for the answer. So nothing is sent twice: the page looks until nothing is left. */
  async #goOn(step: Step) {
    if (step === 'scan') return this.#scan();
    const turn = ++this.#turn;
    this.#keep(step);
    try {
      if (!(await this.#hasKey(turn))) return;
      for (let i = 0; i < LOOKS; i++) {
        if (turn !== this.#turn) return;
        if (step === 'take') {
          const p = await this.#libraries(true);
          if (!stillToTake(p, this.without)) {
            this.#maps = mapsOf(p);
            return await this.#scan();
          }
        } else {
          const r = this.from === 'seerr' ? await this.#seerr(true) : await this.#all(true);
          if ('dryRun' in r ? seerrThrough(r) : isThrough(r)) {
            const done = 'dryRun' in r ? r : await nameWaiting(r);
            return turn === this.#turn ? this.#done(done) : undefined;
          }
        }
        await pause(EVERY);
      }
      throw new Error('not through');
    } catch (e) {
      this.#fail(e, turn);
    }
  }
  /** Once more from the step that failed. Without an answer the server may still be at it. */
  again() {
    if (this.phase !== 'stuck') return;
    if (this.#lost) return void this.#goOn(this.#step);
    void (this.#step === 'take' ? this.#take() : this.#step === 'scan' ? this.#scan() : this.#run());
  }

  /** Gives up or ends: the page is at the form again. What the server has taken over stays. */
  reset() {
    this.#turn++;
    this.#watch();
    this.phase = 'form';
    Object.assign(this, { key: '', file: '', images: '', bad: '', message: '', plan: null, people: null, renamed: [], without: [], typed: {}, left: [], report: null, seerr: null, asksKey: false });
    this.#maps = [];
    try {
      sessionStorage.removeItem(this.#place);
    } catch {
      /* nothing was kept */
    }
  }
}

const moves: Partial<Record<From, Move>> = {};
export const moveFrom = (from: From): Move => (moves[from] ??= new Move(from));
