import { describe, expect, it } from 'vitest';
import { activityLine } from './activity-line';

// The names and overviews are the ones of crates/engine-core (session.rs, live.rs, admin.rs, activity.rs, rights.rs).
const line = (type: string, name: string, overview = '', userId?: string) => activityLine({ id: 1, at: 0, type, name, overview, severity: 'info', userId }, { u1: 'Ben', u2: 'Al is playing chess' });

describe('activityLine', () => {
  it('says who signed in and from where', () => {
    expect(line('AuthenticationSucceeded', 'Ben signed in', 'Swiftly Player on Wohnzimmer from 192.0.2.4', 'u1')).toEqual({ title: 'Ben signed in', sub: 'Swiftly Player · Wohnzimmer · 192.0.2.4' });
    expect(line('AuthenticationFailed', 'Sign-in failed for alex').title).toBe('Sign-in of alex failed');
  });
  it('splits a play line at the known name', () => {
    expect(line('VideoPlayback', 'Al is playing chess is playing Dune', 'Web on Mac (Transcode)', 'u2')).toEqual({ title: 'Al is playing chess is playing Dune', sub: 'Web · Mac' });
    expect(line('VideoPlaybackStopped', 'Ben stopped playing Dune').title).toBe('Ben stopped Dune');
  });
  it('never shows how the server writes a change', () => {
    expect(line('UserPolicyUpdated', 'Policy changed: ("Mia \\"M\\"", UserPolicy { is_admin: false })', 'Ben on Mac (Swiftly Engine)', 'u1')).toEqual({ title: 'Rights of Mia "M" changed', sub: 'Ben · Swiftly Engine · Mac' });
    expect(line('AdminChange', 'requests: ("source", Some("wish"))').title).toBe('Setting changed: Requests');
    expect(line('AdminChange', 'something new: Foo { a: 1 }').title).toBe('Setting changed');
    expect(line('AdminChange', 'library: ("missing titles removed", "Movies \\"4K\\"", 12)').title).toBe('Movies "4K": 12 missing titles removed');
    expect(line('AdminChange', 'library: ("name", "Movies", "Films")').title).toBe('Setting changed');
    expect(line('AdminChange', 'password: "Mia"').title).toBe('Password of Mia changed');
    expect(line('AdminChange', 'sign out device: ("Mia", "Tablet")').title).toBe('Mia signed out on one device');
  });
  it('a scan tells what is new and what is gone', () =>
    expect(line('LibraryScanCompleted', 'Scan of Filme finished', '120 files, 3 new, 0 changed, 1 missing, 4 s')).toEqual({ title: 'Filme scanned', sub: '3 new · 1 missing' }));
  it('an unknown line stays', () => expect(line('Notification', 'Backup drive is full')).toEqual({ title: 'Backup drive is full', sub: '' }));
});
