import { sveltekit } from '@sveltejs/kit/vite';
import adapter from '@sveltejs/adapter-static';
import { defineConfig } from 'vitest/config';
import { proxy } from './proxy';

export default defineConfig({
  plugins: [
    sveltekit({
      adapter: adapter({ fallback: 'index.html', strict: false }),
      router: { type: 'hash' },
      paths: { relative: true },
      // Registered by the push switch in the settings, on the person's tap; not for every visit.
      serviceWorker: { register: false }
    })
  ],
  server: { proxy },
  test: { include: ['src/**/*.test.ts'] }
});
