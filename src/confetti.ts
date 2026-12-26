/** A brief burst around the mascot when a long job is done. */

/** The end of a turn, as the app tells it apart from others, and how long the turn took. */
export type Worked = { finish: number; seconds: number };

/** A turn longer than this, in seconds, is worth it. */
const LONG_JOB = 10 * 60;
/** How long the pieces are on the page, in ms; a little more than their animation in style.css. */
export const LASTS = 1500;
const PIECES = 24;
const FEW = 10; // for something smaller
const COLOURS = ["#e8694a", "#e8537a", "#f2b632", "#2f8f5b", "#4a7fe8"];

export class Celebration {
  private had = new Set<number>(); // finishes

  /** Whether to burst now. Yes only once for each finish, however often it is told, when its alert is
   *  up and the mascot is `there` to be seen. */
  due(view: { mood: string; stage: string }, there: boolean, worked?: Worked | null) {
    if (!there || view.mood !== "done" || view.stage === "calm" || !worked || worked.seconds <= LONG_JOB) return false;
    if (this.had.has(worked.finish)) return false;
    this.had.add(worked.finish);
    return true;
  }
}

/** Throws pieces from `at` and takes them away again. `size` is that of the mascot. */
export function burst(
  at: { x: number; y: number }, size: number, host: HTMLElement = document.body,
  later: (run: () => void, ms: number) => unknown = setTimeout, pieces = PIECES,
) {
  const all = host.ownerDocument.createElement("div");
  all.className = "confetti";
  all.style.left = `${at.x}px`;
  all.style.top = `${at.y}px`;
  for (let i = 0; i < pieces; i++) {
    const piece = host.ownerDocument.createElement("i");
    const angle = (i / pieces) * 2 * Math.PI;
    const far = size * (0.6 + 0.15 * (i % 3));
    piece.style.background = COLOURS[i % COLOURS.length];
    piece.style.setProperty("--x", `${Math.round(Math.cos(angle) * far)}px`);
    piece.style.setProperty("--y", `${Math.round(Math.sin(angle) * far)}px`);
    all.append(piece);
  }
  host.append(all);
  later(() => all.remove(), LASTS);
}

/** The same with fewer pieces. */
export const smallBurst = (at: { x: number; y: number }, size: number, host?: HTMLElement) =>
  burst(at, size, host, undefined, FEW);
