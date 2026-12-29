// Loads Google's Cast sender only where it can work (Chromium on a secure page); everywhere else it returns
// null and no cast button is ever drawn. The receiver is Google's Default Media Receiver: nothing of ours.
import { castCapable } from './rules';

/** The few SDK shapes this app touches (the SDK ships no types). */
export interface CastSdk {
  cast: any; // eslint-disable-line @typescript-eslint/no-explicit-any
  chrome: any; // eslint-disable-line @typescript-eslint/no-explicit-any
}

const SENDER = 'https://www.gstatic.com/cv/js/sender/v1/cast_sender.js?loadCastFramework=1';

export function loadCastSdk(win: Window & typeof globalThis = window, timeoutMs = 8000): Promise<CastSdk | null> {
  if (!castCapable({ userAgent: win.navigator.userAgent, secure: win.isSecureContext })) return Promise.resolve(null);
  const have = () => ((win as any).cast?.framework && (win as any).chrome?.cast ? ({ cast: (win as any).cast, chrome: (win as any).chrome } as CastSdk) : null); // eslint-disable-line @typescript-eslint/no-explicit-any
  const now = have();
  if (now) return Promise.resolve(now);
  return new Promise((resolve) => {
    const done = (ok: boolean) => {
      clearTimeout(timer);
      resolve(ok ? have() : null);
    };
    const timer = setTimeout(() => done(false), timeoutMs);
    (win as any).__onGCastApiAvailable = (ok: boolean) => done(ok); // eslint-disable-line @typescript-eslint/no-explicit-any
    const s = win.document.createElement('script');
    s.src = SENDER;
    s.async = true;
    // No crossorigin attribute: gstatic answers CORP cross-origin (fine under COEP require-corp) but sends no CORS headers.
    s.onerror = () => done(false);
    win.document.head.appendChild(s);
  });
}
