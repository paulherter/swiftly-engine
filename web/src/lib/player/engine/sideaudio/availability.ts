// Whether the experimental side-audio path can run here. It is off unless the user turned it on AND everything it needs
// exists: the decoder file (an optional build, `web/decoders`), cross-origin isolation (SharedArrayBuffer), AudioWorklet.

const KEY = 'swiftly.experimentalSideAudio';
export const DECODER_JS = 'decoders/audio-decoder.js';
export const DECODER_WASM = 'decoders/audio-decoder.wasm';

export function sideAudioSetting(): boolean {
  try {
    return localStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}
export function setSideAudioSetting(on: boolean): void {
  try {
    localStorage.setItem(KEY, on ? '1' : '0');
  } catch {
    /* private window: the setting stays off */
  }
}

let decoderThere: Promise<boolean> | null = null;
/** The decoder is a separate, replaceable file; without it the feature is simply not offered. */
export function decoderPresent(): Promise<boolean> {
  decoderThere ??= fetch(new URL(DECODER_WASM, document.baseURI), { method: 'HEAD' })
    .then((r) => r.ok && !(r.headers.get('content-type') ?? '').includes('text/html'))
    .catch(() => false);
  return decoderThere;
}

/** Everything the page itself needs, without the file. */
export function sideAudioSupported(): boolean {
  return typeof SharedArrayBuffer === 'function' && typeof AudioWorkletNode === 'function' && typeof Worker === 'function' && typeof crossOriginIsolated !== 'undefined' && crossOriginIsolated;
}

/** Only asks for the file when the user turned the experiment on, so a normal visit makes no extra request. */
export async function sideAudioAvailable(): Promise<boolean> {
  return sideAudioSetting() && sideAudioSupported() && (await decoderPresent());
}
