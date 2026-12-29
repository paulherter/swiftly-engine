// Live TV for people (v1): `/livetv/...` (crates/engine-api-swiftly/src/livetv_user.rs).
import { call, callToTheEnd, qs } from './core';
import type { Capabilities } from './types';

export type StreamHealth = 'dead' | 'geo' | 'unknown';
export type ProgramKind = 'movie' | 'series' | 'news' | 'sports' | 'kids' | 'other' | 'unknown';

export interface LiveInfo {
  enabled: boolean;
  channels: number;
  groups: number;
  favorites: number;
  guideFromMs?: number;
  guideToMs?: number;
}
export interface LiveProgram {
  id: string;
  channelId: string;
  title: string;
  subtitle?: string;
  overview?: string;
  startMs: number;
  endMs: number;
  categories?: string[];
  kind: ProgramKind;
  season?: number;
  episode?: number;
  isNew?: boolean;
  isRepeat?: boolean;
}
export interface LiveChannel {
  id: string;
  number?: string;
  name: string;
  logoUrl?: string;
  logoTag?: string;
  groups: string[];
  favorite: boolean;
  now?: LiveProgram;
  next?: LiveProgram;
  health?: StreamHealth;
}
export interface LiveChannelPage { items: LiveChannel[]; nextCursor?: string; total: number }
export interface LiveGuideRow { channel: LiveChannel; programs: LiveProgram[] }
export interface LiveGuidePage { fromMs: number; toMs: number; rows: LiveGuideRow[]; nextCursor?: string; total: number }
export interface LiveGroupList { groups: { name: string; channels: number }[]; favorites: number; total: number }
export interface LivePlan { streamId: string; method: string; url: string; expiresAt: number; container: 'mpegts' | 'hls'; isLive: boolean; sourceId: string; channel: LiveChannel }

export const liveApi = {
  liveInfo: () => call<LiveInfo>('GET', '/livetv'),
  liveChannels: (q: { group?: string; favorite?: boolean; q?: string; limit?: number; cursor?: string } = {}) => call<LiveChannelPage>('GET', `/livetv/channels${qs(q)}`),
  liveFavorite: (id: string, on: boolean) => call<LiveChannel>(on ? 'PUT' : 'DELETE', `/livetv/channels/${id}/favorite`),
  liveGroups: () => call<LiveGroupList>('GET', '/livetv/groups'),
  liveGuide: (q: { from?: number; to?: number; group?: string; favorite?: boolean; limit?: number; cursor?: string } = {}) => call<LiveGuidePage>('GET', `/livetv/guide${qs(q)}`),
  liveProgram: (id: string) => call<{ program: LiveProgram; channel: LiveChannel; onAir: boolean }>('GET', `/livetv/programs/${id}`),
  /** With `accept` the engine answers with something this browser plays: the station's playlist, or its own of the channel. */
  livePlan: (channelId: string, caps: Capabilities) => call<LivePlan>('POST', '/livetv/plan', { channelId, accept: { containers: ['hls'], videoCodecs: caps.videoCodecs, audioCodecs: caps.audioCodecs } }),
  liveClose: (streamId: string) => callToTheEnd<void>('DELETE', `/livetv/streams/${streamId}`).then(() => undefined, () => undefined)
};
