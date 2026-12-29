import { describe, expect, it } from 'vitest';
import { deviceSign, placeNow, playingOn, retryMs, targets, type RemoteDevice } from './remote-rules';

const tv: RemoteDevice = { id: 'tv', own: true, current: false, controllable: true, deviceName: 'Wohnzimmer', app: 'Swiftly Player' };
const playing = (startedAt: number, kind = 'movie') => ({ itemId: 'x', kind, positionMs: 5000, startedAt, paused: false });

describe('devices', () => {
  it('offers only my own reachable devices, never this browser or those of others', () => {
    const l = [tv, { ...tv, id: 'b', own: false }, { ...tv, id: 'c', current: true }, { ...tv, id: 'd', controllable: false }, { deviceName: 'old server' }];
    expect(targets(l).map((d) => d.id)).toEqual(['tv']);
  });
  it('shows what was started last, and no music', () => {
    expect(playingOn([tv])).toBeNull();
    expect(playingOn([{ ...tv, nowPlaying: playing(1) }, { ...tv, id: 'b', nowPlaying: playing(2) }])?.id).toBe('b');
    expect(playingOn([{ ...tv, nowPlaying: playing(3, 'track') }])).toBeNull();
    expect(playingOn([{ ...tv, own: false, nowPlaying: playing(3) }])).toBeNull();
  });
  it('shows what runs in another browser, but sends no film there', () => {
    const l = [{ ...tv, takesPlay: false, nowPlaying: playing(1) }];
    expect(targets(l)).toEqual([]);
    expect(playingOn(l)?.id).toBe('tv');
    expect(targets([{ ...tv, takesPlay: true }])).toHaveLength(1);
  });
  it('knows a television from a phone and a computer', () => {
    expect(deviceSign({ deviceName: 'Android TV' })).toBe('tv');
    expect(deviceSign({ deviceName: 'iPad' })).toBe('mobile');
    expect(deviceSign({ deviceName: 'MacBook' })).toBe('laptop');
    expect(deviceSign({ deviceName: 'Wohnzimmer', app: 'Swiftly Player' })).toBe('tv');
  });
});
describe('the place', () => {
  it('runs with the clock, stands still when paused and never passes the end', () => {
    expect(placeNow({ positionMs: 1000, paused: false }, 100, 3100)).toBe(4000);
    expect(placeNow({ positionMs: 1000, paused: true }, 100, 3100)).toBe(1000);
    expect(placeNow({ positionMs: 1000, paused: false, runtimeMs: 2000 }, 0, 60_000)).toBe(2000);
    expect(placeNow({ positionMs: 1000, paused: false }, 3100, 100)).toBe(1000);
  });
  it('waits longer after every failed try, half a minute at most', () => expect([0, 1, 2, 9].map(retryMs)).toEqual([1000, 2000, 4000, 30_000]));
});
