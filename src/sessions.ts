/** What the session card shows, where and for how long, without the page. */
import type { Screen, Spot } from "./motion";

export type Status = "approval" | "question" | "done" | "failed" | "working" | "idle";
/** How much of its alerts gets through. */
export type Bell = "all" | "balloon" | "silent";
export type Row = {
  session: string;
  project: string;
  status: Status;
  seconds: number | null; // only while waiting or working
  bell: Bell;
  running?: { name: string; seconds: number } | null; // the tool it has been using for a while
  window: boolean; // clicking it can bring a window forward
  cause: number; // number of the event behind its last alert; higher for every later one
};
/** `gone`: its session has ended, and it only keeps its place. */
export type Shown = Row & { gone?: true };

export const STILL = 500; // ms the hand has to rest
export const TREMBLE = 3; // pixels; more is moving
export const LEAVE = 300; // ms the pointer may be off the creature and the card before that closes
export const FOOT = 12; // pixels between the list and the creature, at least
const EDGE = 8; // pixels between the list and the edge of the work area

const WORDS: Record<Status, string> = {
  approval: "onay bekliyor",
  question: "soru sordu",
  done: "bitti",
  failed: "hata verdi",
  working: "çalışıyor",
  idle: "boşta",
};

/** The tool that a session at work has been using for a while. */
const tool = (row: Pick<Shown, "status" | "gone" | "running">) =>
  (!row.gone && row.status === "working" && row.running) || undefined;

/** What it is at: the tool, if there is one to tell of. */
export const label = (row: Pick<Shown, "status" | "gone" | "running">) =>
  row.gone ? "kapandı" : tool(row)?.name ?? WORDS[row.status];

/** For how long it has been at that. */
export function time(row: Pick<Shown, "status" | "gone" | "running" | "seconds">): string {
  const seconds = tool(row)?.seconds ?? row.seconds;
  return seconds === null ? "" : ago(seconds);
}

const BELLS: Record<Bell, string> = {
  all: "Uyarılar açık",
  balloon: "Yalnızca balon",
  silent: "Sessiz",
};

export const bellLabel = (row: Pick<Row, "bell">) => BELLS[row.bell];

/** Whether it waits for an answer without a word: then only the card tells. */
export const unheard = (row: Pick<Row, "status" | "bell">) =>
  row.bell === "silent" && (row.status === "approval" || row.status === "question");

export function ago(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 1) return "<1 dk";
  if (minutes < 60) return `${minutes} dk`;
  return `${Math.floor(minutes / 60)} sa ${minutes % 60} dk`;
}

/** Stands in for the app in a browser. */
export const SAMPLE: Row[] = [
  { session: "a", project: "portfolyo", status: "approval", seconds: 70, bell: "silent", window: true, cause: 0 },
  { session: "b", project: "adisyon", status: "done", seconds: null, bell: "all", window: true, cause: 0 },
  { session: "c", project: "sbypass", status: "working", seconds: 260, bell: "balloon", running: { name: "Bash", seconds: 130 }, window: true, cause: 0 },
  { session: "d", project: "cok-uzun-adli-bir-proje-klasoru-ornegi", status: "working", seconds: 3900, bell: "all", window: false, cause: 0 },
  { session: "e", project: "deneme", status: "idle", seconds: null, bell: "all", window: false, cause: 0 },
];

/** Whether an answer about the sessions is still to be shown, on a card that is `open` or not yet.
 *  `left`: the pointer is gone, so a card that opened now would do so behind its back. */
export const stillWanted = (open: boolean, left: boolean) => open || !left;

/** The newest cause of an alert, on screen or not, when a summoned card tells of them. */
export const newest = (rows: Row[], onScreen: number) => Math.max(onScreen, ...rows.map((row) => row.cause));

/** Whether the card may be up with an alert of that `cause` on screen. `afield`: that has the creature
 *  away from home. Then only a summoned card may, and only if the alert is not newer than `known`. */
export const bears = (afield: boolean, cause: number, known: number | undefined) =>
  !afield || (known !== undefined && cause <= known);

/** The rows, with those `shown` before in their old order at the end: the last one stays where it is,
 *  so none moves away from under the pointer. New ones come on top, and an ended one stays, inert. */
export function steady(rows: Row[], shown: Shown[]): Shown[] {
  const fresh = rows.filter((row) => !shown.some((old) => old.session === row.session));
  const kept = shown.map((old): Shown =>
    rows.find((row) => row.session === old.session) ??
    { ...old, status: "idle", seconds: null, window: false, gone: true });
  return [...fresh, ...kept];
}

/** Where the list goes above the creature, whose top is at `y`, inside the work area. That holds until
 *  the card closes: `bottom` stays, the list grows up from there, and scrolls once it is `room` high. */
export function moor({ x, y }: Spot, { width, height }: { width: number; height: number }, screen: Screen) {
  const top = screen.top + EDGE;
  const bottom = Math.max(y - FOOT, top + height);
  return {
    x: Math.min(Math.max(x - width / 2, screen.left + EDGE), screen.right - width - EDGE),
    bottom,
    room: Math.floor(bottom - top), // whole, or the rows would shift by a fraction
  };
}

/** Whether the pointer is on the creature or its card. Says when it has been off both for a while with
 *  the card open. Times are those of the page's events. */
export class Visit {
  private gone = true;
  private since = -Infinity;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(private over: () => void) {}

  /** The pointer is on one of them. A move from before it left comes late, and says nothing. */
  here(at: number) {
    if (at < this.since) return;
    this.gone = false;
    this.closed();
  }

  /** It has left one of them, maybe for the other. */
  left(at: number, open: boolean) {
    this.gone = true;
    this.since = Math.max(this.since, at);
    if (open) this.opened();
  }

  /** The card opens, maybe behind the back of a pointer that has left already. */
  opened() {
    if (this.gone) this.timer ??= setTimeout(this.over, LEAVE);
  }

  closed() {
    clearTimeout(this.timer);
    this.timer = undefined;
  }

  get leaving() {
    return this.timer !== undefined;
  }
}

/** Holds back what is to be shown while a button is pressed: one that is replaced meanwhile gets no
 *  click. */
export class Press<T> {
  private pressed = false;
  private waiting: { value: T } | undefined;

  constructor(private draw: (value: T) => void) {}

  show(value: T) {
    if (this.pressed) this.waiting = { value };
    else this.draw(value);
  }

  down() {
    this.pressed = true;
  }

  /** Says whether something was held back. */
  up(): boolean {
    this.pressed = false;
    const { waiting } = this;
    this.waiting = undefined;
    if (waiting) this.draw(waiting.value);
    return waiting !== undefined;
  }

  /** Nothing is to be shown any more. */
  forget() {
    this.pressed = false;
    this.waiting = undefined;
  }
}

/** Tells once the hand has rested in one place for a while. */
export class Still {
  private at: { x: number; y: number } | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(private rested: () => void) {}

  move(x: number, y: number) {
    if (this.at && Math.hypot(x - this.at.x, y - this.at.y) <= TREMBLE) return;
    this.spent(x, y);
    this.timer = setTimeout(this.rested, STILL);
  }

  /** A rest here counts no more: it has to move first. */
  spent(x: number, y: number) {
    clearTimeout(this.timer);
    this.at = { x, y };
  }

  leave() {
    clearTimeout(this.timer);
    this.at = undefined;
  }
}
