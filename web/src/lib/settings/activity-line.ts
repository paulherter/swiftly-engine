// The server keeps its log in English and partly as it stands in its code ("policy: (\"Ben\", …)").
// Here a line becomes a sentence in the language of the page. What nobody knows stays as the server wrote it.
import type { ActivityEntry } from '../api/admin';
import { t } from '../i18n';

const quoted = (s: string) => /"((?:\\.|[^"\\])*)"/.exec(s)?.[1]?.replace(/\\(.)/g, '$1') ?? '';

/** What an administrator changed, by the word the server files it under. */
const AREAS: Record<string, () => string> = {
  requests: () => t('Anfragen'),
  transcoding: () => t('Transcoding'),
  optimized: () => t('Kleinere Kopien'),
  stats: () => t('Verlauf'),
  backup: () => t('Sicherungen'),
  'notice-relay': () => t('Mitteilungen aufs Handy'),
  'tmdb key': () => t('TMDB'),
  'music-loudness': () => t('Musik'),
  'music-sound': () => t('Musik'),
  'music apps with the normal password': () => t('Musik')
};

function title(e: ActivityEntry, who: string | undefined): string {
  const s = e.name;
  let m: RegExpExecArray | null;
  switch (e.type) {
    case 'AuthenticationSucceeded':
      return (m = /^(.*) signed in$/.exec(s)) ? t('{name} hat sich angemeldet', { name: m[1]! }) : s;
    case 'AuthenticationFailed':
      return (m = /^Sign-in failed for (.*)$/.exec(s)) ? t('Anmeldung von {name} fehlgeschlagen', { name: m[1]! }) : s;
    case 'VideoPlayback':
    case 'AudioPlayback':
      return play(s, ' is playing ', who, (name, title) => t('{name} spielt {title}', { name, title }));
    case 'VideoPlaybackStopped':
    case 'AudioPlaybackStopped':
      return play(s, ' stopped playing ', who, (name, title) => t('{name} hat {title} beendet', { name, title }));
    case 'LibraryScanCompleted':
      return (m = /^Scan of (.*) finished$/.exec(s)) ? t('{name} eingelesen', { name: m[1]! }) : s;
    case 'ItemDeleted':
      return (m = /^(.*) deleted$/.exec(s)) ? t('{title} gelöscht', { title: m[1]! }) : s;
    case 'UserCreated':
      return quoted(s) ? t('{name} hinzugefügt', { name: quoted(s) }) : s;
    case 'UserDeleted':
      return quoted(s) ? t('{name} entfernt', { name: quoted(s) }) : s;
    case 'UserPolicyUpdated':
      return quoted(s) ? t('Rechte von {name} geändert', { name: quoted(s) }) : s;
    case 'AdminChange': {
      const area = s.split(':', 1)[0]!;
      if (area === 'password') return t('Passwort von {name} geändert', { name: quoted(s) });
      if (area === 'sign out device') return t('{name} auf einem Gerät abgemeldet', { name: quoted(s) });
      if (area === 'unlock user') return t('{name} entsperrt', { name: quoted(s) });
      if (area === 'library' && (m = /^library: \("missing titles removed", (".*"), (\d+)\)$/.exec(s))) {
        const [name, n] = [quoted(m[1]!), Number(m[2])];
        return n === 1 ? t('{name}: 1 fehlender Titel entfernt', { name }) : t('{name}: {n} fehlende Titel entfernt', { name, n });
      }
      const what = AREAS[area]?.();
      return what ? t('Einstellung geändert: {what}', { what }) : t('Einstellung geändert');
    }
    default:
      return s;
  }
}

/** The name of the person may hold the server's words itself, so a known name splits the line. */
function play(s: string, verb: string, who: string | undefined, say: (name: string, title: string) => string): string {
  const at = who && s.startsWith(who + verb) ? who.length : s.indexOf(verb);
  return at > 0 ? say(s.slice(0, at), s.slice(at + verb.length)) : s;
}

/** Where it happened: "Swiftly Player · Wohnzimmer · 192.168.1.40". */
function place(e: ActivityEntry): string {
  const s = e.overview ?? '';
  if (e.type === 'LibraryScanCompleted') {
    const n = (w: string) => Number(new RegExp(`(\\d+) ${w}`).exec(s)?.[1] ?? 0);
    return [n('new') ? t('{n} neu', { n: n('new') }) : '', n('missing') ? t('{n} fehlen', { n: n('missing') }) : ''].filter(Boolean).join(' · ');
  }
  if (e.type.startsWith('Authentication')) return s.replace(/^(.*) on (.*) from (\S+)$/, (_, app: string, device: string, ip: string) => [app, device, ip].filter(Boolean).join(' · '));
  if (/Playback/.test(e.type)) return s.replace(/^(.*?) on (.*?)(?: \(\w+\))?$/, '$1 · $2');
  if (/^(User|AdminChange)/.test(e.type)) return s.replace(/^.*? on (.*) \((.*)\)$/, '$2 · $1');
  return e.type === 'ItemDeleted' ? '' : s;
}

/** Title and small line of one entry; `names` = the people by id, as far as they are known. */
export function activityLine(e: ActivityEntry, names: Record<string, string>): { title: string; sub: string } {
  const who = e.userId ? names[e.userId] : undefined;
  const line = title(e, who);
  return { title: line, sub: [who && !line.includes(who) ? who : '', place(e)].filter(Boolean).join(' · ') };
}
