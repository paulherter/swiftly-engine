// Shared bits of the Swiftly Wish settings: Seerr's permission bits (the server's `perm`), limits and error text.
import type { AutoApprove, RequestSource, RequestsMissing, WishRights } from '#lib/api/admin';
import { errorText } from '#lib/api/error-text';
import type { SeerrTest } from '#lib/api/import';
import { t } from '#lib/i18n';
import { AUTO_SWITCHES } from '#lib/requests';

/** One switch on the page = a mask of bits; "on" means any bit of the mask is set. */
export const RIGHTS = [
  { id: 'request', label: 'Anfragen stellen', mask: 32 | 262_144 | 524_288 },
  { id: 'request4k', label: 'Anfragen in 4K', mask: 1024 | 2048 | 4096 },
  { id: 'autoApprove', label: 'Automatisch freigeben', mask: 128 | 256 | 512 | 32_768 | 65_536 | 131_072 },
  { id: 'autoRequest', label: 'Von der Merkliste anfragen', mask: 8_388_608 | 16_777_216 | 33_554_432 },
  { id: 'manage', label: 'Anfragen verwalten', mask: 16 },
  { id: 'view', label: 'Anfragen anderer sehen', mask: 16_384 }
] as const;

/** Everything that lets a request through without a look at it. */
export const AUTO_BITS = RIGHTS[2].mask;

export const hasBits = (perm: number, mask: number) => (perm & mask) !== 0;
export const withBits = (perm: number, mask: number, on: boolean) => (on ? perm | mask : perm & ~mask);

/** What the person reads when a call failed: no answer, or the server's own sentence. */
export function failText(e: unknown): string {
  return errorText(e);
}

/** Who takes the requests, as the person reads it (the server's own labels are English). */
export const sourceName = (s: RequestSource): string => (s === 'builtin' ? t('Swiftly Wish') : s === 'seerr' ? t('Seerr') : t('Aus'));

export const noLimit = (r: Pick<WishRights, 'quotaMovies' | 'quotaSeries' | 'quotaSeasons'>): boolean => r.quotaMovies == null && r.quotaSeries == null && r.quotaSeasons == null;
export const limitWord = (r: WishRights): string => (r.quotaInherit ? t('Wie alle') : noLimit(r) ? t('Kein Limit') : t('Eigenes'));

/** Why a Seerr is not taken. */
export const seerrProblem = (reason: SeerrTest['reason'] | null): string =>
  reason === 'key' ? t('Seerr hat den API-Schlüssel nicht angenommen.') : reason === 'url' ? t('Unter dieser Adresse läuft kein Seerr.') : reason === 'unreachable' ? t('Seerr antwortet nicht. Stimmen Adresse und Port?') : t('Der Test hat nicht geklappt.');

/** What the requests still lack, as the page says it, and where it is put right: a sheet of the page or the page of the key. `off`: nobody can ask for anything until then. */
export type MissingNote = { title: string; sub: string; to: 'arr' | 'seerr' | 'tmdb'; kind?: 'radarr' | 'sonarr'; off: boolean };
export function missingNote(m: RequestsMissing): MissingNote | null {
  switch (m) {
    case 'seerr':
      return { title: t('Seerr ist nicht verbunden'), sub: t('Prüf Adresse und Schlüssel.'), to: 'seerr', off: true };
    case 'arr':
      return { title: t('Radarr und Sonarr fehlen'), sub: t('Verbinde mindestens eins davon. Vorher kann niemand etwas anfragen.'), to: 'arr', off: true };
    case 'radarr':
      return { title: t('Radarr fehlt'), sub: t('Serien gehen. Filme warten, bis du Radarr verbindest.'), to: 'arr', kind: 'radarr', off: false };
    case 'sonarr':
      return { title: t('Sonarr fehlt'), sub: t('Filme gehen. Serien warten, bis du Sonarr verbindest.'), to: 'arr', kind: 'sonarr', off: false };
    case 'tmdb':
      return { title: t('Die Titelsuche geht nicht'), sub: t('Dieser Server hat keinen TMDB-Schlüssel. Trag einen ein.'), to: 'tmdb', off: true };
    case 'tmdbRestart':
      return { title: t('Starte den Server einmal neu'), sub: t('Der TMDB-Schlüssel gilt ab dem nächsten Start.'), to: 'tmdb', off: true };
    case 'tmdbOwnRefused':
      return { title: t('TMDB nimmt deinen Schlüssel nicht an'), sub: t('Entferne ihn. Nach einem Neustart gilt der eingebaute.'), to: 'tmdb', off: true };
    case 'tmdbRefused':
      return { title: t('TMDB nimmt deinen Schlüssel nicht an'), sub: t('Trag einen anderen ein.'), to: 'tmdb', off: true };
    default:
      return null; // a newer server names something this page does not know
  }
}

/** What goes without somebody saying yes, as the choices of one sheet. `fresh` = new people, there only where Seerr brought that along. */
export const autoChoices = (fresh: boolean): [string, string][] => [...AUTO_SWITCHES.map((s): [string, string] => [s.id, t(s.label)]), ...(fresh ? [['fresh', t('Neue Leute')] as [string, string]] : [])];
export const autoChosen = (a: AutoApprove, fresh: boolean): string[] => [...AUTO_SWITCHES.filter((s) => a[s.id]).map((s) => s.id as string), ...(fresh ? ['fresh'] : [])];
export function autoWord(a: AutoApprove, fresh: boolean): string {
  const on = AUTO_SWITCHES.filter((s) => a[s.id]);
  if (on.length === AUTO_SWITCHES.length) return t('Alles von selbst');
  return on.length ? t('{what} von selbst', { what: on.map((s) => t(s.label)).join(', ') }) : fresh ? t('Neue Leute') : t('Von Hand');
}
