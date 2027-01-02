// One entry point for the pages; each area lives in its own module so waves can grow them apart.
import { inviteApi } from './invite';
import { authApi } from './auth';
import { itemsApi } from './items';
import { playbackApi } from './playback';
import { requestsApi } from './requests';
import { issuesApi } from './issues';
import { setupApi } from './setup';
import { importApi } from './import';
import { identifyApi } from './identify';
import { playlistsApi } from './playlists';
import { liveApi } from './livetv';
import { musicApi } from './music';

export { ApiError, auth, call, engineUrl, root } from './core';
export { imageUrl, posterUrl, stillUrl, userImageUrl, type ImageKind, type Marked, type OutsideSize } from './items';
export { browserCapabilities, forgetLineSpeed, measureBandwidth, networkNo, noteLineSpeed } from './playback';
export { quickConnect, type QcStart, type QcUser } from './auth';

export const v1 = { ...authApi, ...itemsApi, ...playbackApi, ...requestsApi, ...issuesApi, ...setupApi, ...importApi, ...inviteApi, ...playlistsApi, ...identifyApi, ...liveApi, ...musicApi };
