import { t } from '../i18n';

/** The server is there but not ready yet (after an update it converts its data first): said by its last answer. */
class Starting {
  on = $state(false);
}
export const starting = new Starting();

/** What a page says when no answer came. */
export const awayTitle = () => (starting.on ? t('Der Server startet gerade') : t('Server antwortet nicht'));
export const awayText = () => (starting.on ? t('Nach einem Update kann das etwas dauern.') : t('Läuft er noch, oder hängt das WLAN?'));
