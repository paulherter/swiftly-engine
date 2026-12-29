// Full screen across browsers. Desktop and iPad: the element API on the player root. iPhone Safari has no document
// full screen, only the video element's own (`webkitEnterFullscreen`), which shows the native player controls.

export type FsApi = 'element' | 'video' | 'none';

type FsVideo = HTMLVideoElement & {
  webkitEnterFullscreen?: () => void;
  webkitExitFullscreen?: () => void;
  webkitSupportsFullscreen?: boolean;
  webkitDisplayingFullscreen?: boolean;
};
type FsRoot = HTMLElement & { webkitRequestFullscreen?: () => Promise<void> | void };
type FsDoc = Document & { webkitFullscreenElement?: Element | null; webkitExitFullscreen?: () => Promise<void> | void };

/** Which full screen this browser has for the player: the element API first, else the video element's own. */
export function fsApi(root: FsRoot | undefined, video: FsVideo | undefined): FsApi {
  if (root && (typeof root.requestFullscreen === 'function' || typeof root.webkitRequestFullscreen === 'function')) return 'element';
  if (video && typeof video.webkitEnterFullscreen === 'function') {
    // `webkitSupportsFullscreen` is false until the file's size is known, and stays false for a file without a picture.
    // Only that second case says no: the WebKit builds that report false for a file with a picture still enter.
    return video.readyState >= 1 && video.webkitSupportsFullscreen === false && !video.videoWidth ? 'none' : 'video';
  }
  return 'none';
}

export function isFullscreen(doc: Document, video: HTMLVideoElement | undefined): boolean {
  const d = doc as FsDoc;
  return !!(doc.fullscreenElement ?? d.webkitFullscreenElement) || !!(video as FsVideo | undefined)?.webkitDisplayingFullscreen;
}

/** Enters full screen; false when the browser refused or has none. */
export async function enterFullscreen(root: HTMLElement | undefined, video: HTMLVideoElement | undefined): Promise<boolean> {
  const api = fsApi(root, video);
  try {
    if (api === 'element' && root) {
      const r = root as FsRoot;
      await (r.requestFullscreen ? r.requestFullscreen() : r.webkitRequestFullscreen?.());
      return true;
    }
    if (api === 'video' && video) {
      (video as FsVideo).webkitEnterFullscreen?.();
      return true;
    }
  } catch {
    // Refused (no user gesture, or the page is not allowed): the player stays as it is.
  }
  return false;
}

export async function exitFullscreen(doc: Document, video: HTMLVideoElement | undefined): Promise<void> {
  const d = doc as FsDoc;
  try {
    if (doc.fullscreenElement) await doc.exitFullscreen();
    else if (d.webkitFullscreenElement) await d.webkitExitFullscreen?.();
    else if ((video as FsVideo | undefined)?.webkitDisplayingFullscreen) (video as FsVideo).webkitExitFullscreen?.();
  } catch {
    // Already out.
  }
}

/**
 * Turning an iPhone from portrait to landscape while a film plays goes to the native full screen.
 * Only where the element API is missing (iPhone): everywhere else landscape already fills the page.
 */
export function enterOnRotate(s: { landscape: boolean; wasLandscape: boolean; playing: boolean; touch: boolean; api: FsApi; full: boolean }): boolean {
  return s.landscape && !s.wasLandscape && s.playing && s.touch && s.api === 'video' && !s.full;
}
