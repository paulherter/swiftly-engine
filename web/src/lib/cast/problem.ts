// The one text per cast problem.
import { t } from '../i18n';
import type { CastProblem } from './rules';

export function castProblemText(p: CastProblem | 'unreachable'): string {
  if (p === 'unplayable') return t('Das kann dein Cast-Gerät nicht abspielen.');
  if (p === 'unreachable') return t('Das Gerät erreicht den Server unter dieser Adresse nicht. Öffne Swiftly über die Adresse im Heimnetz.');
  return t('Das Übertragen hat nicht geklappt.');
}
