import { auth, v1 } from '../api/client';
import { api } from '../api/core';
import { meApi } from '../api/me';
import type { User } from '../api/types';
import { forgetQc } from './qc-code';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { startOver } from './leave';
import { reload } from './reload';

const USER_KEY = 'swiftly.user';
function storedUser(): User | null {
  try {
    return JSON.parse(localStorage.getItem(USER_KEY) ?? 'null') as User | null;
  } catch {
    return null;
  }
}
function keepUser(u: User | null) {
  try {
    if (u) localStorage.setItem(USER_KEY, JSON.stringify(u));
    else localStorage.removeItem(USER_KEY);
  } catch {
    /* no storage: the name is only missing after a reload */
  }
}

class Session {
  user = $state<User | null>(storedUser());
  /** Bumped when the user changes or removes their picture, so the bar loads it again. */
  avatarRev = $state(0);
  /** Does the user have a profile picture: only then the bar asks for it (no failing request for the initial). */
  hasAvatar = $state(false);
  /** Reads once whether there is a picture (own settings); a failed read keeps the initial. */
  async checkAvatar(read: () => Promise<{ hasAvatar: boolean }> = meApi.settings) {
    try {
      this.hasAvatar = (await read()).hasAvatar;
    } catch {
      this.hasAvatar = false;
    }
  }
  /** Somebody may have given or taken the administrator role since the sign-in: asked once when the page starts. No answer changes nothing. */
  async checkRole(read: () => Promise<User> = meApi.who) {
    const now = await read().catch(() => null);
    if (!now || !this.user || now.id !== this.user.id || now.isAdmin === this.user.isAdmin) return;
    this.user = { ...this.user, isAdmin: now.isAdmin };
    keepUser(this.user);
  }
  /** Signed in = the name is known; the token itself sits in an HttpOnly cookie the page can not read. */
  get signedIn() {
    return this.user !== null;
  }
  async signIn(name: string, password: string) {
    await this.enter((await v1.login(name, password)).user);
  }
  /** Another sign-in way (Quick Connect) hands its token over once; the server turns it into the cookie. */
  async adopt(token: string, user: User) {
    await v1.startSession(token);
    await this.enter(user);
  }
  /** Somebody else was signed in here: the page starts over, nothing of theirs is on it. */
  private async enter(user: User) {
    const other = this.user !== null && this.user.id !== user.id;
    keepUser(user);
    if (other) await startOver('/');
    reload.signedIn();
    this.user = user;
  }
  /** The user signs out, or makes room for the next person: the server ends the session and clears the cookies. */
  async signOut() {
    dropPendingImages();
    await v1.logout().catch(() => undefined);
    this.expire();
  }
  /** The session is over (signed out here, or the server said 401): forget the person and start at the sign-in page. */
  expire() {
    forgetQc(); // the next login page asks for a fresh code, never resumes one of this sign-in
    keepUser(null);
    if (this.user === null) return void goto(resolve('/login'));
    void startOver('/login');
  }
  /** Another tab of this browser changed the person; the cookie is theirs now, so this tab must not go on showing the old one. */
  follow(e: Pick<StorageEvent, 'key'>) {
    if (e.key !== USER_KEY && e.key !== null) return;
    const now = storedUser();
    if (now?.id !== this.user?.id) void startOver(now ? '/' : '/login');
  }
}
export const session = new Session();
if (typeof window !== 'undefined') addEventListener('storage', (e) => session.follow(e));

/** Stops images that are still loading (they carry the session cookie): once the cookie is gone they would answer 401. */
export function dropPendingImages(root: Pick<Document, 'querySelectorAll'> | undefined = typeof document === 'undefined' ? undefined : document): number {
  if (!root) return 0;
  let n = 0;
  for (const img of Array.from(root.querySelectorAll('img'))) {
    if (img.complete || !img.getAttribute('src')) continue;
    img.removeAttribute('src');
    img.removeAttribute('srcset');
    n++;
  }
  return n;
}

/** A 401 signs out only when `/me` agrees: one stray 401 (a request racing a server restart) must not end the session. */
let checking: Promise<void> | null = null;
export async function confirmUnauthorized(fetcher: typeof fetch = fetch, expire = () => session.expire()): Promise<void> {
  checking ??= (async () => {
    let status = 0;
    try {
      status = (await fetcher(api('/me'), { credentials: 'same-origin' })).status;
    } catch {
      // No answer is not a sign-out.
    }
    if (status === 401) expire();
  })().finally(() => (checking = null));
  return checking;
}
auth.onUnauthorized = () => void confirmUnauthorized();
