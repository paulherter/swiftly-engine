import { describe, expect, it } from 'vitest';
import { extraKindLabel, fileRows, pictureWord, sameVersion, versionDetail, versionLabel, versionName } from './extras-rules';
import type { ExtraKind, MediaFile } from './api/types';

const f = (over: Partial<MediaFile>): MediaFile => ({ id: 'f', name: 'x.mkv', size: 0, ...over });

describe('extraKindLabel', () => {
  const de: [ExtraKind, string][] = [
    ['trailer', 'Trailer'],
    ['behind_the_scenes', 'Hinter den Kulissen'],
    ['deleted_scene', 'Entfallene Szene'],
    ['featurette', 'Featurette'],
    ['interview', 'Interview'],
    ['scene', 'Szene'],
    ['short', 'Kurzfilm'],
    ['clip', 'Clip'],
    ['other', 'Extra'],
    ['unknown', 'Extra']
  ];
  for (const [k, label] of de) it(`${k} has a label (${label})`, () => expect(extraKindLabel(k).length).toBeGreaterThan(0));
  it('maps every kind to its own label (German source text is the key)', () => {
    const labels = de.map(([k]) => extraKindLabel(k));
    expect(new Set(labels.slice(0, 8)).size).toBe(8);
    expect(labels[8]).toBe(labels[9]);
  });
  it('an unknown string reads like other', () => expect(extraKindLabel('hologram')).toBe(extraKindLabel('other')));
});

describe('versionName', () => {
  it('drops folder and extension', () => expect(versionName(f({ name: '/movies/Metropolis (1927) - 4K.mkv' }), 0)).toBe('Metropolis (1927) - 4K'));
  it('keeps a name with dots inside', () => expect(versionName(f({ name: 'Film.Director.Cut.mp4' }), 0)).toBe('Film.Director.Cut'));
  it('falls back to a numbered version', () => expect(versionName(f({ name: '  ' }), 1)).toMatch(/2/));
});

describe('versionDetail', () => {
  it('joins codec, container and size', () => expect(versionDetail(f({ videoCodec: 'hevc', container: 'mkv', size: 2 * 1024 ** 3 }))).toMatch(/^HEVC · MKV · 2/));
  it('is empty without facts', () => expect(versionDetail(f({}))).toBe(''));
});

describe('what a file is', () => {
  const film = f({
    container: 'mkv',
    size: 2 * 1024 ** 3,
    streams: [
      { index: 0, kind: 'video', codec: 'hevc', width: 3840, height: 1600, hdrType: 'hdr10', isDefault: true },
      { index: 1, kind: 'audio', codec: 'eac3', channels: 6, language: 'deu', isDefault: true },
      { index: 2, kind: 'audio', codec: 'eac3', channels: 6, language: 'eng', isDefault: false },
      { index: 3, kind: 'subtitle', codec: 'srt', language: 'deu', isDefault: false }
    ]
  });
  it('names the picture by its width: a wide film has fewer lines', () => {
    expect(pictureWord(3840, 1600)).toBe('4K');
    expect(pictureWord(1920, 800)).toBe('1080p');
    expect(pictureWord(720, 576)).toBe('576p');
    expect(pictureWord()).toBe('');
  });
  it('calls a version by the server word, its picture, or its file', () => {
    expect(versionLabel(f({ ...film, versionLabel: "Director's Cut" }), 0)).toBe("Director's Cut");
    expect(versionLabel(film, 0)).toBe('4K · HDR');
    expect(versionLabel(f({ name: 'Film (1927).mkv' }), 0)).toBe('Film (1927)');
  });
  it('says the same sound once and leaves out what is not known', () => {
    const rows = fileRows(film).map(([, v]) => v);
    expect(rows).toHaveLength(4);
    expect(rows[1]).toBe('4K · HEVC · HDR10');
    expect(rows[2]).toBe('E-AC-3 · 5.1');
    expect(fileRows(f({ container: 'mp4' }))).toHaveLength(1);
  });
});

it('finds the same version in the next episode', () => {
  const v = (id: string, height: number, versionLabel?: string) => ({ id, name: `${id}.mkv`, size: 1, versionLabel, streams: [{ index: 0, kind: 'video', codec: 'hevc', isDefault: true, height }] }) as unknown as MediaFile;
  const next = [v('b1', 1080), v('b2', 2160)];
  expect(sameVersion(v('a2', 2160), next)?.id).toBe('b2');
  expect(sameVersion(v('a1', 1080), next)?.id).toBe('b1');
  expect(sameVersion(v('a3', 720), next)).toBeUndefined();
  expect(sameVersion(v('x', 720, 'Extended'), [v('y', 1080), v('z', 1080, 'Extended')])?.id).toBe('z');
  expect(sameVersion(v('a1', 1080), [v('c', 1080)])).toBeUndefined();
});
