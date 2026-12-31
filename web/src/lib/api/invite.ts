// Invite links: the admin makes them, the invited person opens one (anonymous routes).
import { call } from './core';

export interface Invite { userId: string; userName: string; token: string; link: string; qr: string; expiresAt: number }
export interface InviteInfo { userName: string; expiresAt: number }

export const inviteApi = {
  /** Admin: one new single-use link per person (an older unused link stops working). */
  createInvites: (userIds: string[]) => call<{ invites: Invite[] }>('POST', '/admin/invites', { userIds }).then((r) => r.invites),
  /** Anonymous: whom the link is for. 404 = unknown, 410 `invite_gone` = used or expired. */
  inviteInfo: (token: string) => call<InviteInfo>('GET', `/invites/${encodeURIComponent(token)}`),
  /** Anonymous: sets the first password and uses the link up. A password under 8 characters is a 400 and keeps the link. */
  claimInvite: (token: string, password: string) => call<InviteInfo>('POST', `/invites/${encodeURIComponent(token)}/claim`, { password })
};

/** The address a person opens: the web app of THIS server with the hash route of the claim page. */
export function inviteLink(token: string): string {
  return `${new URL('./', location.href).href}#/claim?token=${encodeURIComponent(token)}`;
}

/** An address that leads to this server only from the network it stands in: an invited person elsewhere gets nowhere with it. */
export function onlyAtHome(host: string): boolean {
  const h = host.toLowerCase().replace(/^\[|\]$/g, '');
  if (h.includes(':')) return h === '::1' || /^(f[cd]|fe[89ab])/.test(h);
  if (/^[\d.]+$/.test(h)) return /^(10|127|169\.254|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(h);
  // One word is a name of the own router, as are these endings.
  return !h.includes('.') || /\.(local|localhost|lan|home|internal|fritz\.box|home\.arpa)$/.test(h);
}
