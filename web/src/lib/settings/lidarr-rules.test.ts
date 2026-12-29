import { describe, expect, it } from 'vitest';
import { firstLists, lidarrBody, oneFolder, oneOf } from './lidarr-rules';

const probe = { status: { app: 'Lidarr', version: '3.1.6' }, qualityProfiles: [{ id: 1, name: 'Any' }], metadataProfiles: [{ id: 1, name: 'None' }, { id: 2, name: 'Standard' }], rootFolders: [{ path: '/music', accessible: true }] } as unknown as Parameters<typeof firstLists>[0];
const saved = { url: 'http://lidarr:8686', apiKey: '****9f2a', qualityProfileId: 1, metadataProfileId: 2, rootFolder: '/music', monitor: 'all', monitorNewItems: 'all', enabled: true } as Parameters<typeof lidarrBody>[0];

describe('Lidarr in the settings', () => {
  it('takes the first profiles, the metadata profile None only when there is no other', () => {
    expect(firstLists(probe)).toEqual({ qualityProfileId: 1, metadataProfileId: 2, rootFolder: '/music' });
    expect(firstLists({ ...probe, metadataProfiles: [{ id: 1, name: 'None' }] })?.metadataProfileId).toBe(1);
  });
  it('says so when Lidarr has no folder yet', () => expect(firstLists({ ...probe, rootFolders: [] })).toBeNull());
  it('never sends back what the server shows of the key', () => expect('apiKey' in lidarrBody(saved)).toBe(false));
  it('keeps a saved choice Lidarr no longer has', () => {
    expect(oneOf([{ id: 1, name: 'Any' }], 7).map(([id]) => id)).toEqual([1, 7]);
    expect(oneFolder([], '/old')).toEqual([['/old', '/old']]);
  });
});
