import { describe, expect, it } from 'vitest';
import { outsideCode, outsideWhy } from './outside-rules';
import { t } from '../i18n';
import { placeNetEn } from '../i18n/place-net';

const CODES = ['domain_invalid', 'domain_port', 'domain_home', 'no_dns', 'acme_dns', 'no_answer', 'acme_unreachable', 'bad_certificate', 'other_server', 'acme_elsewhere', 'proxy_lost', 'port_busy', 'acme_limit', 'acme_caa', 'acme_offline', 'acme_refused', 'acme_unproven', 'disk', 'files_unreadable', 'files_no_certificate', 'files_no_key', 'files_mismatch', 'files_name', 'files_expired'];

describe('remote access', () => {
  it('has a sentence of its own for every code, in both languages', () => {
    const keys: string[] = [];
    const key = ((k: string) => (keys.push(k), k)) as typeof t;
    for (const tls of ['own', 'proxy'] as const) for (const c of CODES) outsideWhy(c, { tls, httpsPort: 8920 }, key);
    expect(keys).not.toContain('Das hat nicht geklappt');
    for (const k of keys) expect(placeNetEn[k], k).toBeTruthy();
  });
  it('names the port for the router, and the proxy only when there is one', () => {
    expect(outsideWhy('no_answer', { tls: 'own', httpsPort: 9443 }, t)).toContain('9443');
    expect(outsideWhy('no_answer', { tls: 'proxy', httpsPort: 9443 }, t)).toMatch(/proxy/i);
  });
  it('finds the code in an answer', () => {
    expect(outsideCode('request: files_no_key')).toBe('files_no_key');
    expect(outsideCode('terms')).toBe('terms');
    expect(outsideCode('something else')).toBe('');
  });
});
