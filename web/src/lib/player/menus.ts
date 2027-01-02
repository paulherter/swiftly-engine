// What the player's full-screen menus list (app: PlayerMenuSheets.swift, whose rows come from the core): "Untertitel & Ton" with
// both track lists, "Aussehen" of the subtitles, "Einstellungen" with one page of choices per row, and the chapters.
// Pure: the page hands in what exists, the menu components draw the rows.

import { SUB_COLOURS, SUB_GROUNDS, SUB_POSITIONS, groundOf, type SubColour, type SubGround, type SubLook, type SubPosition } from './sublook';
import { SUB_SIZES, type SubSize } from './subsize';

export type Level = 'tracks' | 'look' | 'options' | 'speed' | 'sleep' | 'picture' | 'quality' | 'version' | 'chapters' | 'subsize' | 'subcolour' | 'subbg' | 'subpos';
export type Tab = 'subs' | 'audio';

export type Row =
  | { kind: 'check'; id: string; label: string; /** behind the name of a track: codec and channels */ tech?: string; detail?: string; on: boolean; disabled?: boolean }
  | { kind: 'nav'; id: Level; label: string; value: string }
  | { kind: 'heading'; label: string }
  | { kind: 'rule' };

export type Page = { level: Level; title?: string; back?: Level; rows: Row[] };

/** The speeds of the core (`SPEED_VALUES`). */
export const SPEEDS = [0.75, 1, 1.25, 1.5, 2] as const;

/** The minutes the sleep timer offers (`PlayerMenuSpecs.sleepShown`). */
export const SLEEP_MINUTES = [0, 15, 30, 60] as const;

/** The translation: German text in, the display language out. */
type Tr = (de: string, vars?: Record<string, string | number>) => string;
type Pick = { id: string; label: string; tech?: string; detail?: string; on: boolean; disabled?: boolean };

export type MenuInput = {
  /** Which of the two lists of "Untertitel & Ton" the page holds. */
  tab: Tab;
  /** A live channel: no speed, no quality, no version. */
  live?: boolean;
  speed: number;
  /** The sleep timer in minutes, 0 = off. */
  sleep: number;
  fill: boolean;
  /** Size of text subtitles. */
  subSize: SubSize;
  /** Colour, background and place of text subtitles. */
  subLook: SubLook;
  /** Streams of the file as the page names them. */
  subs: Pick[];
  audios: Pick[];
  /** The browser-side sound experiment, when offered. */
  sideOffer: { on: boolean } | null;
  /** The chapters of the file (empty = no chapter button); the running one is on. */
  chapters: Pick[];
  /** Several files of the title (versions). */
  versions: Pick[];
  /** The levels of a running stream ladder (empty = original only). */
  levels: Pick[];
  autoLevel: Pick | null;
  /** Without a ladder: the original and the steps the server can convert to. */
  steps: Pick[];
  /** The film is there in one quality and nothing may be converted. */
  oneQuality?: boolean;
  /** Whether the automatic may change while the film plays; absent = it has no say here. */
  follow?: boolean;
  /** What the quality row says. */
  qualityValue: string;
  decimal: string;
};

/** "Normal", "0,75×", "1,25×": the speed as the Player app words it. */
export function speedLabel(v: number, decimal = ','): string {
  return v === 1 ? 'Normal' : `${String(v).replace('.', decimal)}×`;
}

/** "Aus", "30 Min.", "1 Std.". */
export const sleepLabel = (min: number, tr: Tr): string => (min === 0 ? tr('Aus') : min === 60 ? tr('1 Std.') : tr('{n} Min.', { n: min }));

const SIZE_LABEL: Record<SubSize, string> = { small: 'Klein', normal: 'Normal', large: 'Groß', xlarge: 'Sehr groß' };
export const subSizeLabel = (v: SubSize, tr: Tr): string => tr(SIZE_LABEL[v]);
const GROUND_LABEL: Record<SubGround, string> = { none: 'Ohne', shadow: 'Schatten', box: 'Fläche' };

/** "Weiß", "Gelb", "Grau" (the Player's words). */
export const subColourLabel = (v: SubColour, tr: Tr): string => tr(v === 'yellow' ? 'Gelb' : v === 'grey' ? 'Grau' : 'Weiß');
/** "Unten", "Höher". */
export const subPositionLabel = (v: SubPosition, tr: Tr): string => tr(v === 'raised' ? 'Höher' : 'Unten');

const check = (p: Pick): Row => ({ kind: 'check', id: p.id, label: p.label, tech: p.tech, detail: p.detail, on: p.on, disabled: p.disabled });

export function buildPage(level: Level, m: MenuInput, tr: Tr): Page {
  switch (level) {
    case 'tracks': {
      if (m.tab === 'subs') {
        return { level, title: tr('Untertitel & Ton'), rows: [{ kind: 'check', id: 'sub:off', label: tr('Aus'), on: !m.subs.some((s) => s.on) }, ...m.subs.map(check)] };
      }
      const rows: Row[] = m.audios.map(check);
      if (m.sideOffer) rows.push({ kind: 'rule' }, { kind: 'check', id: 'side', label: tr('Experiment: Ton im Browser umwandeln'), on: m.sideOffer.on });
      return { level, title: tr('Untertitel & Ton'), rows };
    }
    case 'chapters':
      return { level, title: tr('Kapitel'), rows: m.chapters.map(check) };
    case 'options': {
      const rows: Row[] = [];
      if (!m.live) rows.push({ kind: 'nav', id: 'speed', label: tr('Geschwindigkeit'), value: speedLabel(m.speed, m.decimal) });
      rows.push({ kind: 'nav', id: 'sleep', label: tr('Schlafzeit'), value: sleepLabel(m.sleep, tr) }, { kind: 'nav', id: 'picture', label: tr('Bild'), value: m.fill ? tr('Füllen') : tr('Original') });
      if (m.live) return { level, title: tr('Einstellungen'), rows };
      // Nothing to choose: no row.
      if (!m.oneQuality) rows.push({ kind: 'nav', id: 'quality', label: tr('Qualität'), value: m.qualityValue });
      if (m.versions.length > 1) rows.push({ kind: 'nav', id: 'version', label: tr('Version'), value: m.versions.find((v) => v.on)?.label ?? '' });
      return { level, title: tr('Einstellungen'), rows };
    }
    case 'sleep':
      return { level, title: tr('Schlafzeit'), back: 'options', rows: SLEEP_MINUTES.map((v) => ({ kind: 'check' as const, id: `sleep:${v}`, label: sleepLabel(v, tr), on: v === m.sleep })) };
    case 'look':
      return { level, title: tr('Untertitel-Aussehen'), back: 'tracks', rows: [] };
    case 'speed':
      return { level, title: tr('Geschwindigkeit'), back: 'options', rows: SPEEDS.map((v) => ({ kind: 'check' as const, id: `speed:${v}`, label: speedLabel(v, m.decimal), on: v === m.speed })) };
    case 'picture':
      return {
        level,
        title: tr('Bild'),
        back: 'options',
        rows: [
          { kind: 'check', id: 'fill:0', label: tr('Original'), on: !m.fill },
          { kind: 'check', id: 'fill:1', label: tr('Füllen'), on: m.fill }
        ]
      };
    case 'subsize':
      return { level, title: tr('Größe'), back: 'look', rows: SUB_SIZES.map((v) => ({ kind: 'check' as const, id: `subsize:${v}`, label: subSizeLabel(v, tr), on: v === m.subSize })) };
    case 'subcolour':
      return { level, title: tr('Farbe'), back: 'look', rows: SUB_COLOURS.map((v) => ({ kind: 'check' as const, id: `subcolour:${v}`, label: subColourLabel(v, tr), on: v === m.subLook.colour })) };
    case 'subbg':
      return { level, title: tr('Hintergrund'), back: 'look', rows: SUB_GROUNDS.map((v) => ({ kind: 'check' as const, id: `subbg:${v}`, label: tr(GROUND_LABEL[v]), on: v === groundOf(m.subLook) })) };
    case 'subpos':
      return { level, title: tr('Position'), back: 'look', rows: SUB_POSITIONS.map((v) => ({ kind: 'check' as const, id: `subpos:${v}`, label: subPositionLabel(v, tr), on: v === m.subLook.position })) };
    case 'quality': {
      const rows: Row[] = m.levels.length > 1 && m.autoLevel ? [check(m.autoLevel), ...m.levels.map(check)] : m.steps.map(check);
      if (m.follow !== undefined) rows.push({ kind: 'rule' }, { kind: 'check', id: 'follow', label: tr('Beim Abspielen anpassen'), on: m.follow });
      return { level, title: tr('Qualität'), back: 'options', rows };
    }
    case 'version':
      return { level, title: tr('Version'), back: 'options', rows: m.versions.map(check) };
  }
}
