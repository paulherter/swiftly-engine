import { expect, test } from 'vitest';
import { onlyAtHome } from './invite';

test('which addresses work only at home', () => {
  for (const h of ['192.168.1.20', '10.0.0.4', '172.16.0.1', '172.31.9.9', '127.0.0.1', '169.254.3.4', 'localhost', 'nas', 'NAS.local', 'nas.fritz.box', 'nas.lan', 'box.home.arpa', '[::1]', '[fd00::1]', '[fe80::1]']) expect(onlyAtHome(h), h).toBe(true);
  for (const h of ['engine.example.org', '172.32.0.1', '172.15.0.1', '8.8.8.8', '100.72.1.2', 'nas.example.com', 'local.example.org', '10.example.org', '[2001:db8::1]']) expect(onlyAtHome(h), h).toBe(false);
});
