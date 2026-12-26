import type { Occasion } from "./lines";
import type { Mascot } from "./mascot";
import type { Home, Range } from "./motion";

export type Patience = "calm" | "normal" | "hasty";
/** As the app sends them, with the mascot that is really shown. */
export type Settings = {
  mascot: Mascot;
  sound: boolean;
  /** 0 to 100. */
  volume: number;
  pause: boolean;
  patience: Patience;
  home: Home | null;
  /** Name of the monitor `home` is on, `null` for the primary one. It may be unplugged. */
  screen: string | null;
  range: Range | null;
  /** Most little ones shown: 0 off, 255 unlimited. */
  helpers: number;
  /** Whether Ctrl+Alt+Y goes to the alert. */
  shortcut: boolean;
  /** Whether an alert lingers at its bubble while the user is not absorbed. */
  linger: boolean;
  /** Whether new versions are looked for and installed. */
  update: boolean;
  /** Whether recordings and shared screens show neither the creature nor the settings window. */
  hide_from_capture: boolean;
  /** The longest throw, in CSS pixels; 0 without one. */
  throw_record: number;
  /** The user's own phrases, said besides the built-in ones. */
  lines: Record<Occasion, string[]>;
};

export const DEFAULTS: Settings = {
  mascot: "pitir",
  sound: true,
  volume: 50,
  pause: true,
  patience: "normal",
  home: null,
  screen: null,
  range: null,
  helpers: 4,
  shortcut: true,
  linger: true,
  update: true,
  hide_from_capture: false,
  throw_record: 0,
  lines: { wake: [], hit: [], shake: [], throw: [], land: [] },
};

/** The range with its ends at least 10 points apart: the one just `moved` gives way. */
export function apart({ start, end }: Range, moved: "start" | "end"): Range {
  if (end - start >= 10) return { start, end };
  return moved === "start" ? { start: end - 10, end } : { start, end: start + 10 };
}
