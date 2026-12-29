// Decodes the side audio and keeps the shared ring filled. Messages in: init, seek, stop. Out: ready, error, ended.
import { loadDecoder, type SideDecoder } from './decoder';
import { RingWriter, type RingInit } from './ring';

type In = { type: 'init'; ring: RingInit; url: string; base: string; startMs: number } | { type: 'seek'; ms: number } | { type: 'stop' };

let dec: SideDecoder | null = null;
let writer: RingWriter | null = null;
let pending: { planar: Float32Array[]; frames: number; at: number } | null = null;
let running = false;
let ended = false;

function pump() {
  if (!running || !dec || !writer) return;
  // Keep about a second queued; sleep a little while the ring is full.
  for (let guard = 0; guard < 64; guard++) {
    if (!pending) {
      const d = dec.next();
      if (!d) {
        ended = true;
        postMessage({ type: 'ended' });
        return;
      }
      pending = { planar: d.planar, frames: d.frames, at: 0 };
    }
    pending.at += writer.write(pending.planar, pending.frames - pending.at, pending.at);
    if (pending.at < pending.frames) break;
    pending = null;
  }
  setTimeout(pump, 10);
}

self.onmessage = async (e: MessageEvent<In>) => {
  const m = e.data;
  try {
    if (m.type === 'init') {
      dec = await loadDecoder(m.base);
      writer = new RingWriter(m.ring);
      const info = dec.open(m.url, m.ring.sampleRate);
      dec.seek(m.startMs);
      writer.flush(m.startMs);
      running = true;
      postMessage({ type: 'ready', ...info });
      pump();
    } else if (m.type === 'seek' && dec && writer) {
      pending = null;
      dec.seek(m.ms);
      writer.flush(m.ms);
      if (ended) {
        ended = false;
        running = true;
        pump();
      }
    } else if (m.type === 'stop') {
      running = false;
      dec?.close();
      dec = null;
    }
  } catch (err) {
    postMessage({ type: 'error', message: String(err) });
  }
};
