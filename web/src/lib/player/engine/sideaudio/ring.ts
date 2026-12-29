// A lock-free ring of planar float audio in a SharedArrayBuffer: the worker writes decoded frames, the
// AudioWorklet reads them. One writer, one reader; counters only grow (Atomics), the slot is `counter % capacity`.
// The reader owns `read`, the writer owns `write`; a seek goes through `flush` (the reader empties on its next turn).

const H_WRITE = 0;
const H_READ = 1;
/** Position of the first frame after the last flush, in ms of the file. */
const H_BASE_MS = 2;
const H_FLUSH = 3;
/** Playback ratio in parts per million around 1 (the drift nudge); 0 = exactly 1. */
const H_RATIO_PPM = 4;
/** Write counter at the last flush: the frame of `H_BASE_MS`. */
const H_ORIGIN = 5;
const HEADER_INTS = 8;

export interface RingInit {
  buffer: SharedArrayBuffer;
  channels: number;
  capacity: number;
  sampleRate: number;
}

export function createRing(channels: number, capacity: number, sampleRate: number): RingInit {
  const buffer = new SharedArrayBuffer(HEADER_INTS * 4 + channels * capacity * 4);
  return { buffer, channels, capacity, sampleRate };
}

abstract class Ring {
  protected h: Int32Array;
  protected data: Float32Array[];
  constructor(protected init: RingInit) {
    this.h = new Int32Array(init.buffer, 0, HEADER_INTS);
    this.data = Array.from({ length: init.channels }, (_, c) => new Float32Array(init.buffer, HEADER_INTS * 4 + c * init.capacity * 4, init.capacity));
  }
  /** Frames waiting to be read. */
  get available(): number {
    return Atomics.load(this.h, H_WRITE) - Atomics.load(this.h, H_READ);
  }
}

export class RingWriter extends Ring {
  /** Room for this many frames. */
  get free(): number {
    return this.init.capacity - this.available;
  }
  /** Writes up to `frames` frames from planar `src`; returns how many fit. */
  write(src: Float32Array[], frames: number, offset = 0): number {
    const n = Math.min(frames, this.free);
    const w = Atomics.load(this.h, H_WRITE);
    for (let c = 0; c < this.data.length; c++) {
      const from = src[Math.min(c, src.length - 1)];
      for (let i = 0; i < n; i++) this.data[c][(w + i) % this.init.capacity] = from[offset + i];
    }
    Atomics.store(this.h, H_WRITE, w + n);
    return n;
  }
  /** Asks the reader to drop everything; the next frame written is `baseMs` into the file. */
  flush(baseMs: number): void {
    Atomics.store(this.h, H_BASE_MS, Math.round(baseMs));
    Atomics.store(this.h, H_ORIGIN, Atomics.load(this.h, H_WRITE));
    Atomics.store(this.h, H_FLUSH, 1);
  }
  get flushing(): boolean {
    return Atomics.load(this.h, H_FLUSH) === 1;
  }
}

export class RingReader extends Ring {
  /** Fractional read position inside the current frame, for a ratio other than 1. */
  private frac = 0;
  /** Fills planar `out` with `frames` frames (silence where the ring ran dry); returns frames really read. */
  read(out: Float32Array[], frames: number): number {
    if (Atomics.compareExchange(this.h, H_FLUSH, 1, 0) === 1) {
      Atomics.store(this.h, H_READ, Atomics.load(this.h, H_ORIGIN));
      this.frac = 0;
    }
    const ratio = 1 + Atomics.load(this.h, H_RATIO_PPM) / 1e6;
    let r = Atomics.load(this.h, H_READ);
    const w = Atomics.load(this.h, H_WRITE);
    const cap = this.init.capacity;
    let got = 0;
    for (let i = 0; i < frames; i++) {
      // The next frame needs r and r + 1 for the interpolation.
      if (r + 1 >= w) {
        for (let c = 0; c < out.length; c++) out[c].fill(0, i);
        break;
      }
      for (let c = 0; c < out.length; c++) {
        const d = this.data[Math.min(c, this.data.length - 1)];
        out[c][i] = d[r % cap] * (1 - this.frac) + d[(r + 1) % cap] * this.frac;
      }
      this.frac += ratio;
      const step = Math.floor(this.frac);
      this.frac -= step;
      r += step;
      got++;
    }
    Atomics.store(this.h, H_READ, r);
    return got;
  }
  /** The position of the next frame to play, in ms of the file. */
  positionMs(): number {
    return Atomics.load(this.h, H_BASE_MS) + ((Atomics.load(this.h, H_READ) - Atomics.load(this.h, H_ORIGIN)) / this.init.sampleRate) * 1000;
  }
}

/** The drift controller's nudge: playback ratio of the reader (1 = as is). Callable from the page thread. */
export function setRatio(init: RingInit, ratio: number): void {
  Atomics.store(new Int32Array(init.buffer, 0, HEADER_INTS), H_RATIO_PPM, Math.round((ratio - 1) * 1e6));
}
/** Where the audio is now, in ms of the file (page thread). */
export function ringPositionMs(init: RingInit): number {
  return new RingReader(init).positionMs();
}
