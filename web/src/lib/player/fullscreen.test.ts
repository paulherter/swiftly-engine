import { describe, expect, it } from 'vitest';
import { enterOnRotate, fsApi, type FsApi } from './fullscreen';

const iphoneVideo = (over: object = {}) => ({ webkitEnterFullscreen: () => {}, readyState: 4, webkitSupportsFullscreen: true, videoWidth: 1280, ...over }) as unknown as HTMLVideoElement;
const root = (over: object = {}) => ({ requestFullscreen: () => Promise.resolve(), ...over }) as unknown as HTMLElement;

describe('full screen', () => {
  it('uses the element API when there is one', () => {
    expect(fsApi(root(), iphoneVideo())).toBe('element');
  });
  it('falls back to the video element on iPhone Safari', () => {
    expect(fsApi({} as HTMLElement, iphoneVideo())).toBe('video');
    expect(fsApi(undefined, iphoneVideo())).toBe('video');
  });
  it('says none when the file cannot go full screen or nothing exists', () => {
    expect(fsApi({} as HTMLElement, iphoneVideo({ webkitSupportsFullscreen: false, videoWidth: 0 }))).toBe('none');
    expect(fsApi({} as HTMLElement, iphoneVideo({ webkitSupportsFullscreen: false }))).toBe('video');
    expect(fsApi({} as HTMLElement, iphoneVideo({ readyState: 0, webkitSupportsFullscreen: false }))).toBe('video');
    expect(fsApi({} as HTMLElement, {} as HTMLVideoElement)).toBe('none');
  });
  it('enters on rotation only on a touch device with the video API, while playing', () => {
    const base = { landscape: true, wasLandscape: false, playing: true, touch: true, api: 'video' as FsApi, full: false };
    expect(enterOnRotate(base)).toBe(true);
    expect(enterOnRotate({ ...base, playing: false })).toBe(false);
    expect(enterOnRotate({ ...base, wasLandscape: true })).toBe(false);
    expect(enterOnRotate({ ...base, api: 'element' })).toBe(false);
    expect(enterOnRotate({ ...base, touch: false })).toBe(false);
    expect(enterOnRotate({ ...base, full: true })).toBe(false);
    expect(enterOnRotate({ ...base, landscape: false })).toBe(false);
  });
});
