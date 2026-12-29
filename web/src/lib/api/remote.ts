import { call } from './core';

const TICKS = 10_000;
const at = (id: string) => `/sessions/${encodeURIComponent(id)}/playing`;

/** Commands to another device of this person. `delivered` 0 = it did not hear it. */
export const remoteApi = {
  play: (id: string, itemId: string, startMs: number, file?: string) =>
    call<{ delivered: number }>('POST', at(id), { itemIds: [itemId], playCommand: 'PlayNow', startPositionTicks: Math.round(startMs) * TICKS, ...(file && { mediaSourceId: file }) }),
  pause: (id: string, on: boolean) => call<{ delivered: number }>('POST', `${at(id)}/${on ? 'Pause' : 'Unpause'}`),
  stop: (id: string) => call<{ delivered: number }>('POST', `${at(id)}/Stop`),
  seek: (id: string, ms: number) => call<{ delivered: number }>('POST', `${at(id)}/Seek?seekPositionTicks=${Math.round(ms) * TICKS}`)
};
