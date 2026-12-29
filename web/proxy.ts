// ENGINE_URL / ENGINE_TOKEN (env only): point the dev server at a running engine; the token is added by the proxy and never reaches the browser.
export const proxy = Object.fromEntries(
  ['/swiftly', '/items', '/Users', '/videos', '/QuickConnect'].map((p) => [
    p,
    {
      target: process.env.ENGINE_URL ?? 'http://127.0.0.1:8096',
      changeOrigin: true,
      ws: true,
      headers: process.env.ENGINE_TOKEN ? { authorization: `Bearer ${process.env.ENGINE_TOKEN}` } : {}
    }
  ])
);
