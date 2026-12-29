import { t } from './i18n';
import { toast } from './parts/toast';

/** Hands a file of the server to the browser's downloads. */
export function saveFile(url: string, name = '') {
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  toast(t('Wird geladen'), 'down2');
}
