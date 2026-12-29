import { describe, expect, it } from 'vitest';
import { ownHlsPlayer } from './native';

const says = (a: '' | 'maybe') => ({ canPlayType: () => a }) as Pick<HTMLVideoElement, 'canPlayType'>;

describe('who plays HLS', () => {
  it('Safari with its own player', () => expect(ownHlsPlayer(says('maybe'), 'Apple Computer, Inc.', true)).toBe(true));
  it('Chrome with hls.js, also when it says it can play HLS', () => expect(ownHlsPlayer(says('maybe'), 'Google Inc.', true)).toBe(false));
  it('Firefox with hls.js', () => expect(ownHlsPlayer(says(''), '', true)).toBe(false));
  it('a browser without MediaSource with what it has', () => expect(ownHlsPlayer(says('maybe'), 'Google Inc.', false)).toBe(true));
});
