// Text subtitles as WebVTT in a <track>. A track the engine has not extracted yet comes as a part around the
// playhead (X-Subtitle-Partial); we ask again before its end, after seeks and now and then, and swap the cues in
// without touching the video. The track stays `hidden`: the browser only times the cues (cuechange/activeCues), WE draw
// them in an overlay over the picture (`cuebox.ts`), so Chromium and WebKit cannot lay them out differently.
import { parsePartial, shouldRefetch, type SubRange } from '../logic';
import { CUEBOX_CLASS, cueboxBaseCss, cueFontPx, parseCueMarkup, pictureRect, placeBlock, type Band } from '../cuebox';
import type { SubPosition } from '../sublook';
import type { SubtitleRenderer } from './types';

const STYLE_ID = 'swiftly-cuebox-style';

export class VttRenderer implements SubtitleRenderer {
  private range: SubRange | null = null;
  private fetchedAt = 0;
  private busy = false;
  private blob: string | null = null;
  private dead = false;
  private position: SubPosition = 'bottom';
  private controlsH = 0;
  private avoid: Band[] = [];
  private el: HTMLTrackElement | null = null;
  private watch: ResizeObserver | null = null;
  private overlay: HTMLDivElement | null = null;
  private block: HTMLDivElement | null = null;
  private shown = '';
  private layoutKey = '';
  /** iPhone's own full screen player draws the video itself: there the browser's cues are the only ones that show. */
  private nativeFs = false;
  private onBegin = (): void => this.setNative(true);
  private onEnd = (): void => this.setNative(false);

  /** `address(atMs)` builds the request for the part from `atMs` on. */
  constructor(
    private video: HTMLVideoElement,
    private address: (atMs: number) => string
  ) {}

  /** "Höher" lifts the cues; applies to the cues now on screen and to every part loaded later. */
  setPosition(p: SubPosition): void {
    this.position = p;
    this.layout();
  }

  /** The height the control bar covers at the bottom of the element (0 = hidden) and the other controls over the picture. */
  setControlsHeight(h: number, avoid: Band[] = []): void {
    this.controlsH = h;
    this.avoid = avoid;
    this.layout();
  }

  private setNative(on: boolean): void {
    this.nativeFs = on;
    if (this.el) this.el.track.mode = on ? 'showing' : 'hidden';
  }

  private ensureOverlay(): void {
    if (this.overlay) return;
    const doc = this.video.ownerDocument;
    if (!doc.getElementById(STYLE_ID)) {
      const st = doc.createElement('style');
      st.id = STYLE_ID;
      st.textContent = cueboxBaseCss();
      doc.head.appendChild(st);
    }
    const o = doc.createElement('div');
    o.className = CUEBOX_CLASS;
    o.setAttribute('aria-hidden', 'true');
    const blk = doc.createElement('div');
    o.appendChild(blk);
    // Right after the video: the controls come later in the page and paint above it.
    this.video.after(o);
    this.overlay = o;
    this.block = blk;
  }

  /** The cues active now, drawn as sanitised lines (textContent only, never HTML). Fades in and out by opacity. */
  private sync(): void {
    if (this.dead || !this.el) return;
    // Read from the cue list at the playhead (cuechange only says "look again"): a freshly swapped track has its
    // activeCues a moment late, which would blink the text out and in.
    const cues = this.el.track.cues;
    if (!cues) return;
    const now = this.video.currentTime;
    const texts: string[] = [];
    for (let i = 0; i < cues.length; i++) if (cues[i].startTime <= now && now < cues[i].endTime) texts.push((cues[i] as VTTCue).text ?? '');
    const key = texts.join('\u0000');
    if (key === this.shown) return;
    this.shown = key;
    this.ensureOverlay();
    const blk = this.block!;
    if (!texts.length) return void blk.classList.remove('on');
    blk.textContent = '';
    for (const t of texts)
      for (const line of parseCueMarkup(t)) {
        const row = blk.ownerDocument.createElement('div');
        row.className = 'l';
        const span = row.ownerDocument.createElement('span');
        if (!line.length) span.textContent = '\u200b';
        for (const seg of line) {
          let node: Node = blk.ownerDocument.createTextNode(seg.text);
          for (const tag of [seg.u && 'u', seg.i && 'i', seg.b && 'b']) {
            if (!tag) continue;
            const w = blk.ownerDocument.createElement(tag);
            w.appendChild(node);
            node = w;
          }
          span.appendChild(node);
        }
        row.appendChild(span);
        blk.appendChild(row);
      }
    this.layoutKey = '';
    this.layout();
    blk.classList.add('on');
  }

  /** Puts the overlay on the picture and the cue block above the controls. Runs on resize, controls and size changes. */
  private layout(): void {
    const o = this.overlay;
    const blk = this.block;
    if (!o || !blk || this.dead || !this.shown) return;
    const v = this.video;
    const frame = { boxW: v.clientWidth, boxH: v.clientHeight, videoW: v.videoWidth, videoH: v.videoHeight, cover: getComputedStyle(v).objectFit === 'cover' };
    if (frame.boxW <= 0 || frame.boxH <= 0) return;
    const scale = parseFloat(getComputedStyle(o).getPropertyValue('--sub-scale')) || 1;
    const key = [frame.boxW, frame.boxH, frame.videoW, frame.videoH, frame.cover, this.controlsH, this.avoid.map((a) => `${a.top}-${a.bottom}`).join(','), scale, this.position, v.offsetLeft, v.offsetTop, this.shown].join('|');
    if (key === this.layoutKey) return;
    this.layoutKey = key;
    const pic = pictureRect(frame);
    o.style.left = `${v.offsetLeft + pic.left}px`;
    o.style.top = `${v.offsetTop + pic.top}px`;
    o.style.width = `${pic.width}px`;
    o.style.height = `${pic.height}px`;
    blk.style.fontSize = `${cueFontPx(pic, scale)}px`;
    const h = blk.offsetHeight;
    const edge = placeBlock({ pic, boxH: frame.boxH, h, position: this.position, controlsH: this.controlsH, avoid: this.avoid });
    blk.style.top = `${edge - h - pic.top}px`;
  }

  async start(): Promise<void> {
    // A resize, rotation or full screen change while paused fires no tick: lay out again when the video box changes.
    if (typeof ResizeObserver !== 'undefined') {
      this.watch = new ResizeObserver(() => this.layout());
      this.watch.observe(this.video);
    }
    this.video.addEventListener('webkitbeginfullscreen', this.onBegin);
    this.video.addEventListener('webkitendfullscreen', this.onEnd);
    await this.load(true);
  }

  tick(): void {
    if (this.dead) return;
    // The look or the size may have changed while paused: layout checks its inputs and acts only on a change.
    this.sync();
    this.layout();
    if (this.busy) return;
    if (shouldRefetch(this.range, this.video.currentTime, (Date.now() - this.fetchedAt) / 1000)) void this.load(false);
  }

  private async load(first: boolean): Promise<void> {
    this.busy = true;
    try {
      const res = await fetch(this.address(this.video.currentTime * 1000), { credentials: 'omit' });
      if (!res.ok) throw new Error(String(res.status));
      const range = parsePartial(res.headers.get('x-subtitle-partial'));
      const blob = URL.createObjectURL(new Blob([await res.text()], { type: 'text/vtt' }));
      if (this.dead) return void URL.revokeObjectURL(blob);
      for (const tr of [...this.video.querySelectorAll('track')]) tr.remove();
      const el = document.createElement('track');
      el.kind = 'subtitles';
      el.src = blob;
      el.addEventListener('load', () => this.sync());
      this.el = el;
      this.video.appendChild(el);
      el.track.mode = this.nativeFs ? 'showing' : 'hidden';
      el.track.addEventListener('cuechange', () => this.sync());
      if (this.blob) URL.revokeObjectURL(this.blob);
      this.blob = blob;
      this.range = range;
      this.fetchedAt = Date.now();
    } catch (e) {
      // The first load failing is the caller's news; a later refresh failing is tried again on the next tick.
      if (first) throw e;
    } finally {
      this.busy = false;
    }
  }

  destroy(): void {
    this.dead = true;
    this.watch?.disconnect();
    this.watch = null;
    this.video.removeEventListener('webkitbeginfullscreen', this.onBegin);
    this.video.removeEventListener('webkitendfullscreen', this.onEnd);
    this.overlay?.remove();
    this.overlay = null;
    this.block = null;
    this.el = null;
    for (const tr of [...this.video.querySelectorAll('track')]) tr.remove();
    if (this.blob) URL.revokeObjectURL(this.blob);
    this.blob = null;
  }
}
