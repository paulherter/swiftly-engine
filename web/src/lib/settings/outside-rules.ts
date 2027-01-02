// What the page "Remote access" says about the own domain: the state in words, and what to do.
import type { Outside } from '../api/admin';
import type { t as T } from '../i18n';

type Tr = typeof T;

/** One sentence on what is wrong and one on what to do, by the code of the server. */
export function outsideWhy(code: string, o: Pick<Outside, 'tls' | 'httpsPort'>, t: Tr): string {
  const port = o.httpsPort ?? 0;
  const own = o.tls !== 'proxy';
  switch (code) {
    case 'domain_invalid': return t('Trag eine Domain ein, zum Beispiel film.example.org.');
    case 'domain_port': return t('Let’s Encrypt kommt nur über Port 443. Trag die Domain ohne Port ein.');
    case 'domain_home': return t('Für diesen Namen gibt es kein öffentliches Zertifikat. Nimm eine Domain aus dem Internet.');
    case 'no_dns': case 'acme_dns': return t('Die Domain führt noch nirgendwohin. Trag bei ihrem Anbieter deine Adresse ein.');
    case 'no_answer': return own ? t('Dort antwortet niemand. Leite im Router Port 443 auf Port {port} dieses Servers weiter.', { port }) : t('Dort antwortet niemand. Prüf, ob der Proxy läuft und Port 443 zu ihm führt.');
    case 'acme_unreachable': return t('Let’s Encrypt kommt nicht durch. Leite im Router Port 443 auf Port {port} dieses Servers weiter.', { port });
    case 'bad_certificate': return own ? t('Browser vertrauen diesem Zertifikat nicht. Nimm eines von einer bekannten Stelle.') : t('Das Zertifikat des Proxys gilt nicht für diese Domain. Stell es im Proxy neu aus.');
    case 'other_server': case 'acme_elsewhere': return t('Dort antwortet ein anderer Server. Prüf, wohin Domain und Router führen.');
    case 'proxy_lost': return t('Der Proxy findet Swiftly nicht. Prüf die Adresse, an die er weiterleitet.');
    case 'port_busy': return t('Port {port} ist schon belegt. Gib dem Server mit SWIFTLY_HTTPS_PORT einen anderen.', { port });
    case 'acme_limit': return t('Zu viele Versuche. Swiftly wartet und versucht es dann von selbst wieder.');
    case 'acme_caa': return t('Die Domain lässt Let’s Encrypt nicht zu. Ändere bei ihrem Anbieter den CAA-Eintrag.');
    case 'acme_offline': return t('Let’s Encrypt ist gerade nicht erreichbar. Swiftly versucht es von selbst wieder.');
    case 'disk': return t('Der Ordner config lässt sich nicht beschreiben. Prüf seine Rechte.');
    case 'files_unreadable': return t('Der Server kann die Dateien nicht lesen. Prüf Pfad und Rechte.');
    case 'files_no_certificate': return t('In der ersten Datei steht kein Zertifikat.');
    case 'files_no_key': return t('In der zweiten Datei steht kein Schlüssel, den der Server lesen kann.');
    case 'files_mismatch': return t('Zertifikat und Schlüssel gehören nicht zusammen.');
    case 'files_name': return t('Das Zertifikat gilt nicht für diese Domain.');
    case 'files_expired': return t('Das Zertifikat ist abgelaufen. Leg ein neues an dieselbe Stelle.');
    default: return code.startsWith('acme_') ? t('Let’s Encrypt hat kein Zertifikat ausgestellt. Swiftly versucht es später wieder.') : t('Das hat nicht geklappt');
  }
}

const CODE = /\b(?:domain|files|proxy)_[a-z_]+|\bterms\b/;
/** The code in what the server answered to a change. */
export const outsideCode = (message: string): string => CODE.exec(message)?.[0] ?? '';

export const tlsWord = (v: Outside['tls'], t: Tr): string => (v === 'own' ? t('Let’s Encrypt') : v === 'files' ? t('Eigene Dateien') : t('Reverse-Proxy'));
