import { describe, expect, it } from 'vitest';
import { firstLevel, isLiveConversion, ladderTop, ladderUrl, limitedUrl, pieceAt, readLadder, room } from './live-ladder';
import { HOLD_MS, MAX_HOLD_MS, afterChange, newHold } from './engine/live-abr';

describe('the list of a film that is converted while it plays', () => {
  it('is known by its address', () => {
    expect(isLiveConversion({ method: 'transcode', url: '/swiftly/v1/play/a/transcode/main.m3u8?sig=s' })).toBe(true);
    expect(isLiveConversion({ method: 'transcode', url: '/swiftly/v1/end/master.m3u8?sig=s' })).toBe(false);
    expect(isLiveConversion({ method: 'direct_play', url: '/swiftly/v1/play/a/file?sig=s' })).toBe(false);
  });
  it('keeps everything else of the address', () => {
    expect(ladderUrl('/swiftly/v1/play/a/transcode/main.m3u8?sig=s&maxKbps=4000&maxHeight=1080&audio=2', 20_000)).toBe('/swiftly/v1/play/a/transcode/master.m3u8?sig=s&maxKbps=20000&maxHeight=1080&audio=2');
    expect(ladderUrl('/swiftly/v1/play/a/transcode/main.m3u8?sig=s', 8000)).toBe('/swiftly/v1/play/a/transcode/master.m3u8?sig=s&maxKbps=8000');
    expect(ladderUrl('/a/transcode/main.m3u8?sig=s&startMs=60000', 8000)).toBe('/a/transcode/master.m3u8?sig=s&startMs=60000&maxKbps=8000');
    expect(ladderUrl('/a/transcode/main.m3u8?sig=s&startMs=60000', 8000, true)).toBe('/a/transcode/master.m3u8?sig=s&maxKbps=8000');
  });
  it('can name another limit for the conversion alone', () => {
    expect(limitedUrl('/a/transcode/main.m3u8?sig=s&maxKbps=8000&audio=2', 4000)).toBe('/a/transcode/main.m3u8?sig=s&maxKbps=4000&audio=2');
  });
  it('reaches to 20 Mbit/s, higher only for a higher choice, and stays below the file', () => {
    expect(room(undefined, 60_000)).toBe(20_000);
    expect(room(4000, 60_000)).toBe(20_000);
    expect(room(40_000, 60_000)).toBe(40_000);
    expect(room(4000, 12_000)).toBe(11_999);
    expect(room(undefined, undefined)).toBe(20_000);
  });
  it('has the chosen step in it', () => {
    expect(ladderTop(8000, 20_000)).toBe(20_000);
    expect(ladderTop(8000, 9000)).toBe(8000); // the list would go from 9000 to 4000
    expect(ladderTop(8000, 5000)).toBe(5000);
    expect(ladderTop(undefined, 20_000)).toBe(20_000);
    expect(ladderTop(0, 20_000)).toBe(20_000);
  });
  it('is read with its addresses', () => {
    const l = readLadder('#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=8000000,AVERAGE-BANDWIDTH=7000000\nmain.m3u8?maxKbps=8000\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1,BANDWIDTH=4000000\nmain.m3u8?maxKbps=4000\n', 'http://x/play/a/transcode/master.m3u8?sig=s');
    expect(l).toEqual([{ kbps: 8000, url: 'http://x/play/a/transcode/main.m3u8?maxKbps=8000' }, { kbps: 4000, url: 'http://x/play/a/transcode/main.m3u8?maxKbps=4000' }]);
    expect(firstLevel(l, 5000)?.kbps).toBe(4000);
    expect(firstLevel(l, Infinity)?.kbps).toBe(8000);
    expect(firstLevel(l, 100)?.kbps).toBe(4000);
    expect(firstLevel([], 100)).toBeUndefined();
  });
  it('finds the piece of a place', () => {
    const t = '#EXTM3U\n#EXTINF:3.0,\n0.mp4\n#EXTINF:3.0,\n1.mp4\n#EXTINF:1.5,\n2.mp4\n';
    expect([0, 2.9, 3, 7, 99].map((s) => pieceAt(t, 'http://x/a/main.m3u8', s))).toEqual(['0', '0', '1', '2', '2'].map((n) => `http://x/a/${n}.mp4`));
  });
});

describe('going up again after a change', () => {
  it('waits longer each time going up was wrong, and forgets that later', () => {
    let h = newHold();
    h = afterChange(h, false, 0);
    expect(h.ms).toBe(HOLD_MS);
    h = afterChange(h, true, 20_000);
    h = afterChange(h, false, 30_000);
    expect(h.ms).toBe(HOLD_MS * 2);
    for (let i = 1; i < 9; i++) h = afterChange(afterChange(h, true, i * 100_000), false, i * 100_000 + 5000);
    expect(h.ms).toBe(MAX_HOLD_MS);
    h = afterChange(afterChange(h, true, 2_000_000), false, 2_100_000);
    expect(h.ms).toBe(HOLD_MS);
  });
});
