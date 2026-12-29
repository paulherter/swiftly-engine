// The binding to the optional decoder build (`web/decoders`: FFmpeg LGPL, audio only). The C side is
// `decoders/shim/audio_decoder.c`; the exports below must match it. Runs inside the worker only.
import { DECODER_JS } from './availability';

export interface DecoderInfo {
  channels: number;
  sampleRate: number;
  durationS: number;
}
export interface Decoded {
  /** Planar float, one array per channel. */
  planar: Float32Array[];
  frames: number;
  /** Position of the first frame, ms of the file. */
  ptsMs: number;
}
export interface SideDecoder {
  open(url: string, outRate: number): DecoderInfo;
  seek(ms: number): void;
  /** Next decoded block, or `null` at the end of the file. */
  next(): Decoded | null;
  close(): void;
}

interface Mod {
  _sa_open(outRate: number): number;
  _sa_seek(ms: number): number;
  _sa_next(): number;
  _sa_channels(): number;
  _sa_rate(): number;
  _sa_duration_ms(): number;
  _sa_pts_ms(): number;
  _sa_plane(ch: number): number;
  _sa_close(): void;
  HEAPF32: Float32Array;
}

/** Synchronous Range reads of the cached MKA: the shim's AVIO callback is synchronous and a worker may use sync XHR. */
function rangeReader(url: string) {
  let size = -1;
  const xhr = (hdr: string) => {
    const x = new XMLHttpRequest();
    x.open('GET', url, false);
    x.overrideMimeType('text/plain; charset=x-user-defined');
    x.setRequestHeader('Range', hdr);
    x.send();
    return x;
  };
  return {
    size: () => {
      if (size < 0) {
        const m = /\/(\d+)$/.exec(xhr('bytes=0-0').getResponseHeader('Content-Range') ?? '');
        size = m ? Number(m[1]) : 0;
      }
      return size;
    },
    read: (pos: number, len: number): Uint8Array => {
      const x = xhr(`bytes=${pos}-${pos + len - 1}`);
      const s = x.responseText;
      const out = new Uint8Array(s.length);
      for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i) & 0xff;
      return out;
    }
  };
}

/** Loads the decoder. Throws when the file is missing: the page then keeps the server AAC path. */
export async function loadDecoder(base: string): Promise<SideDecoder> {
  const glue = (await import(/* @vite-ignore */ new URL(DECODER_JS, base).href)) as { default: (o: object) => Promise<Mod> };
  let reader: ReturnType<typeof rangeReader> | null = null;
  const mod = await glue.default({
    locateFile: (f: string) => new URL(`decoders/${f}`, base).href,
    // Called from the shim's AVIO callbacks.
    saSize: () => reader?.size() ?? 0,
    saRead: (pos: number, len: number, dest: number) => {
      const b = reader?.read(pos, len) ?? new Uint8Array(0);
      mod.HEAPF32.buffer.byteLength; // keep the heap view fresh after growth
      new Uint8Array((mod as unknown as { HEAPU8: Uint8Array }).HEAPU8.buffer, dest, b.length).set(b);
      return b.length;
    }
  });
  return {
    open(url, outRate) {
      reader = rangeReader(url);
      if (mod._sa_open(outRate) !== 0) throw new Error('decoder: cannot open');
      return { channels: mod._sa_channels(), sampleRate: outRate, durationS: mod._sa_duration_ms() / 1000 };
    },
    seek: (ms) => void mod._sa_seek(ms),
    next() {
      const frames = mod._sa_next();
      if (frames <= 0) return null;
      const ch = mod._sa_channels();
      const planar = Array.from({ length: ch }, (_, c) => {
        const p = mod._sa_plane(c) >> 2;
        return mod.HEAPF32.slice(p, p + frames);
      });
      return { planar, frames, ptsMs: mod._sa_pts_ms() };
    },
    close: () => mod._sa_close()
  };
}
