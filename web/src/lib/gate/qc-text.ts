import { ApiError } from '#lib/api/core';
import { t } from '#lib/i18n';

/** What the phone half of the login says when no code could be fetched: the cause, in plain words. */
export function qcStartError(e: unknown): string {
  if (e instanceof ApiError && e.status === 429) return t('Gerade sind zu viele Anmeldecodes offen. Versuch es in ein paar Minuten noch mal.');
  if (e instanceof ApiError && e.kind === 'offline') return t('Keine Verbindung. Versuch es gleich noch mal.');
  return t('Der Code lässt sich gerade nicht holen.');
}
