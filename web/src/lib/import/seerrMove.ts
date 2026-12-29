// The words of the move from Seerr, and whether there is anything to move.
import { ApiError } from '../api/core';
import { errorText } from '../api/error-text';
import type { SeerrProblem, SeerrReport } from '../api/import';
import { t } from '../i18n';

/** German line for a failed plan or move. */
export function moveErrorText(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === 'not_found') return t('Dieser Server kann noch nicht von Seerr umziehen.');
    if (e.code === 'invalid_request' || e.code === 'invalid') {
      return /api key|refused/i.test(e.message)
        ? t('Seerr hat den API-Schlüssel nicht angenommen. Nimm den Schlüssel eines Admins.')
        : t('Seerr ist nicht erreichbar oder nicht eingerichtet.');
    }
  }
  return errorText(e);
}

/** One plain German line for a problem of the report. */
export function problemText(p: SeerrProblem): string {
  switch (p.code) {
    case 'user_unmatched':
      return t('{name} gibt es hier nicht. Lege die Person an und starte den Umzug noch mal.', { name: p.subject });
    case 'server_no_key':
      return t('{name}: In Seerr fehlt der API-Schlüssel. Trag die Verbindung unter Anfragen von Hand ein.', { name: p.subject });
    case 'server_bad_address':
      return t('{name}: Die Adresse ist nicht brauchbar. Trag die Verbindung unter Anfragen von Hand ein.', { name: p.subject });
    case 'title_unknown':
      return t('{n} Titel konnten nicht benannt werden. Sie heißen vorerst TMDB und die Nummer.', { n: p.subject });
    case 'issue_type':
      return t('Problem {id} hat eine unbekannte Art und wurde nicht übernommen.', { id: p.subject });
    case 'unreadable':
      return t('Nicht lesbar in Seerr: {part}. Das wurde nicht übernommen.', { part: p.subject });
    case 'incomplete':
      return t('Seerr hat nicht alles geliefert: {part}. Starte den Umzug später noch mal.', { part: p.subject });
    case 'not_available':
      return t('Diese Seerr-Version hat das nicht: {part}. Es wurde nicht übernommen.', { part: p.subject });
    case 'override_no_user':
      return t('Regel {id}: Keine der Personen gibt es hier. Die Regel wurde nicht übernommen.', { id: p.subject });
    case 'override_invalid':
      return t('Regel {id} ist nicht brauchbar (Bedingung oder Ziel fehlt). Sie wurde nicht übernommen.', { id: p.subject });
    case 'override_limit':
      return t('Regel {id}: Es sind schon 50 Regeln da. Sie wurde nicht übernommen.', { id: p.subject });
    case 'slider_unsupported':
      return t('Die Reihe „{name}“ gibt es hier nicht. Sie wurde nicht übernommen.', { name: p.subject });
    case 'notify_agent_unsupported':
      return t('Die Benachrichtigung „{name}“ gibt es hier nicht. Nutze einen Webhook.', { name: p.subject });
    case 'notify_auth_header':
      return t('Der Webhook braucht in Seerr eine Kopfzeile zur Anmeldung. Er wurde nicht übernommen.');
    case 'notify_bad_address':
      return t('Die Webhook-Adresse ist nicht brauchbar. Sie wurde nicht übernommen.');
    default:
      return p.subject;
  }
}

/** Anything to write? Then the button says so; otherwise the move is already complete. */
export const hasWork = (r: SeerrReport) =>
  r.requests.created + r.servers.created + r.blocklist.created + r.issues.created + r.users.rightsSet + r.overrides.created + r.watchlist.created + r.sliders.created + r.notifications.created > 0 || r.defaults.rightsSet || r.defaults.quotaSet;
