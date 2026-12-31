import { describe, expect, it, vi } from 'vitest';

/** Every question to the browser hangs until all are asked: a chain of them would never get that far. */
describe('probeCaps', () => {
  it('asks the browser for all picture formats at once, and only once', async () => {
    let open = () => {};
    const gate = new Promise<void>((r) => (open = r));
    const asked: string[] = [];
    vi.stubGlobal('navigator', {
      mediaCapabilities: {
        decodingInfo: async (c: { video: { contentType: string } }) => {
          asked.push(c.video.contentType);
          if (asked.length === 7) open();
          await gate;
          return { supported: !c.video.contentType.includes('hvc1'), powerEfficient: true };
        }
      }
    });
    vi.stubGlobal('window', {});
    vi.stubGlobal('document', { createElement: () => ({ canPlayType: () => '' }) });
    const { probeCaps } = await import('./caps');
    const [a, b] = await Promise.all([probeCaps(), probeCaps()]);
    expect(asked).toHaveLength(7);
    expect(a).toBe(b);
    expect(a.videoCodecs).toEqual(['h264', 'vp9', 'av1']);
    vi.unstubAllGlobals();
  });
});
