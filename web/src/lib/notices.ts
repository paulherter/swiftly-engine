// What a notice says and where it leads. The engine sends a key and arguments, never a sentence; the words are here.
import type { Notice } from './api/notices';
import { dayText, ourWords } from './requests';

type Tr = (de: string, vars?: Record<string, string | number>) => string;
const text = (v: unknown): string => (typeof v === 'string' ? v.trim() : '');

/** Headline and an optional second line for a notice. German texts are the keys of the i18n tables. */
export function noticeText(n: Pick<Notice, 'event' | 'args'>, tr: Tr): { title: string; sub: string } {
  const title = text(n.args.title);
  const name = title || tr('Ohne Titel');
  const artist = text(n.args.artist);
  const subtitle = text(n.args.subtitle);
  const season = Number(n.args.season) || 0;
  const episode = Number(n.args.episode) || 0;
  const code = [season ? `S${season}` : '', episode ? `F${episode}` : ''].filter(Boolean).join(' · ');
  const reason = text(n.args.reason);
  const nos = Array.isArray(n.args.seasons) ? n.args.seasons.filter((x) => typeof x === 'number') : [];
  const seasons = nos.length ? tr(nos.length > 1 ? 'Staffeln {n}' : 'Staffel {n}', { n: nos.join(', ') }) : '';
  // Approved, and not out yet: the day, or an empty text while nobody knows it.
  const day = n.args.notOut;
  const out = typeof day !== 'string' ? null : day ? tr('Erscheint am {day}', { day: dayText(day) }) : tr('Noch nicht erschienen');
  switch (n.event) {
    case 'request_approved':
    case 'music_request_approved':
      return { title: tr('„{title}“ ist freigegeben', { title: name }), sub: out ?? artist };
    case 'request_available':
    case 'music_request_available':
      return { title: tr('„{title}“ ist jetzt da', { title: name }), sub: artist };
    case 'request_declined':
    case 'music_request_declined':
      return { title: tr('„{title}“ wurde abgelehnt', { title: name }), sub: artist };
    case 'request_failed':
    case 'music_request_failed':
      return { title: tr('„{title}“ hat nicht geklappt', { title: name }), sub: tr(ourWords(reason)) || artist };
    case 'request_pending':
    case 'music_request_pending':
      return { title: tr('Neue Anfrage: {title}', { title: name }), sub: artist };
    case 'issue_created':
      return { title: tr('Neues Problem: {title}', { title: name }), sub: '' };
    case 'issue_comment':
      return { title: tr('Neue Antwort zu „{title}“', { title: name }), sub: '' };
    case 'issue_resolved':
      return { title: tr('Problem gelöst: {title}', { title: name }), sub: '' };
    case 'delete_request_pending':
      return { title: tr('Löschen angefragt: {title}', { title: name }), sub: [text(n.args.actor), seasons].filter(Boolean).join(' · ') };
    case 'delete_request_done':
      return { title: tr('„{title}“ wurde gelöscht', { title: name }), sub: seasons };
    case 'delete_request_declined':
      return { title: tr('„{title}“ wird nicht gelöscht', { title: name }), sub: [seasons, reason].filter(Boolean).join(' · ') };
    case 'new_episode':
      return { title: tr('Neue Folge: {title}', { title: name }), sub: [code, subtitle].filter(Boolean).join(' · ') };
    case 'new_album': {
      const count = Number(n.args.count) || 0;
      return count > 1
        ? { title: tr('Neue Alben von {artist}', { artist: artist || tr('Ohne Titel') }), sub: tr('{n} Alben', { n: count }) }
        : { title: tr('Neues Album: {title}', { title: name }), sub: artist };
    }
    case 'update_available':
      return { title: tr('Neue Version vom Server: {version}', { version: text(n.args.version) }), sub: '' };
    case 'password_needed': {
      const count = Number(n.args.count) || 0;
      return { title: count > 1 ? tr('{n} Personen brauchen einen Einladungslink', { n: count }) : tr('Eine Person braucht einen Einladungslink'), sub: text(n.args.names) };
    }
    case 'account_refused':
      return { title: tr('{name} ist nicht mehr verbunden', { name: text(n.args.service) }), sub: '' };
    case 'plugin_message':
      return { title: text(n.args.plugin), sub: text(n.args.text) };
    case 'test':
      return { title: tr('Mitteilungen sind an'), sub: tr('So sieht eine aus.') };
    default:
      return { title: tr('Neue Mitteilung'), sub: '' };
  }
}

export type NoticePage =
  | { page: 'item' | 'album' | 'artist'; id: string }
  | { page: 'request'; kind: 'movie' | 'tv'; id: string; request: string }
  | { page: 'outAlbum' | 'outArtist'; mbid: string };
type Aimed = Pick<Notice, 'event' | 'itemId' | 'requestId' | 'issueId' | 'deleteRequestId' | 'about'>;

/** The page of the title a notice is about. null: none is known, or the list is the better place ([`noticeHref`]). */
export function noticePage(n: Aimed, music = true): NoticePage | null {
  const a = n.about;
  if (!a || n.issueId || n.deleteRequestId) return null;
  if (a.kind === 'artist' || a.kind === 'album' || a.kind === 'track') {
    // Who decides does it in the list.
    if (!music || n.event === 'music_request_pending') return null;
    const artist = a.kind === 'artist';
    if (a.itemId) return { page: artist ? 'artist' : 'album', id: a.itemId };
    return a.mbid && a.kind !== 'track' ? { page: artist ? 'outArtist' : 'outAlbum', mbid: a.mbid } : null;
  }
  // The reason and the button to ask again stand on the page of the request, also when some of a show is here.
  const there = n.event === 'request_available' || n.event === 'new_episode';
  if (there && a.itemId) return { page: 'item', id: a.itemId };
  return n.requestId && a.tmdbId !== null ? { page: 'request', kind: a.kind === 'movie' ? 'movie' : 'tv', id: String(a.tmdbId), request: n.requestId } : null;
}

/** Shown while there is no picture. */
export function noticeSign(n: Pick<Notice, 'event' | 'about'>): 'music' | 'person' | 'tv' | 'film' | 'people' | 'bell' {
  if (n.event === 'password_needed') return 'people';
  const kind = n.about?.kind;
  if (kind === 'artist') return 'person';
  if (kind === 'album' || kind === 'track' || n.event === 'new_album' || n.event.startsWith('music_')) return 'music';
  if (kind === 'series' || n.event === 'new_episode') return 'tv';
  return kind === 'movie' || /^(request|issue|delete_request)_/.test(n.event) ? 'film' : 'bell';
}

/** The page a notice opens: the title when it has one, else the requests or problems page; null = nothing to open (a music notice of before, while music is off). */
export function noticeHref(n: Pick<Notice, 'itemId' | 'requestId' | 'issueId'> & Partial<Pick<Notice, 'event' | 'deleteRequestId'>>, music = true): '/settings/system' | '/item/[id]' | '/music/artist/[id]' | '/requests' | '/music/requests' | '/issues' | '/settings/people' | '/settings/account/links' | null {
  if (n.deleteRequestId) return '/requests';
  // An engine before `about`: its item is the artist.
  if (n.event === 'new_album') return n.itemId && music ? '/music/artist/[id]' : null;
  if (n.itemId && !n.event?.startsWith('music_')) return '/item/[id]';
  if (n.issueId) return '/issues';
  if (n.requestId) return !n.event?.startsWith('music_') ? '/requests' : music ? '/music/requests' : null;
  if (n.event === 'password_needed') return '/settings/people';
  if (n.event === 'update_available') return '/settings/system';
  if (n.event === 'account_refused') return '/settings/account/links';
  return null;
}

/** "gerade eben", "vor 5 Min.", "vor 3 Std.", "vor 2 Tagen" for the first week, then the date. */
export function noticeAge(createdAt: number, now: number, tr: Tr, locale: string): string {
  const ms = createdAt < 1e11 ? createdAt * 1000 : createdAt;
  const min = Math.floor((now - ms) / 60_000);
  if (min < 1) return tr('gerade eben');
  if (min < 60) return tr('vor {n} Min.', { n: min });
  const h = Math.floor(min / 60);
  if (h < 24) return tr('vor {n} Std.', { n: h });
  const d = Math.floor(h / 24);
  if (d < 7) return d === 1 ? tr('gestern') : tr('vor {n} Tagen', { n: d });
  return new Date(ms).toLocaleDateString(locale, { day: 'numeric', month: 'short', year: 'numeric' });
}

/** The badge: nothing for 0, "9+" from ten on. */
export const unreadBadge = (n: number): string => (n <= 0 ? '' : n > 9 ? '9+' : String(n));
