/** What the session card shows, without the page. */
export type Status = "approval" | "question" | "done" | "failed" | "working" | "idle";
/** How much of its alerts gets through. */
export type Bell = "all" | "balloon" | "silent";
export type Row = {
  session: string;
  project: string;
  status: Status;
  seconds: number | null; // only while waiting or working
  bell: Bell;
  window: boolean; // clicking it can bring a window forward
};

export const STILL = 500; // ms the hand has to rest
export const TREMBLE = 3; // pixels; more is moving

const WORDS: Record<Status, string> = {
  approval: "onay bekliyor",
  question: "soru sordu",
  done: "bitti",
  failed: "hata verdi",
  working: "çalışıyor",
  idle: "boşta",
};

export const label = (row: Pick<Row, "status">) => WORDS[row.status];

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
  { session: "a", project: "portfolyo", status: "approval", seconds: 70, bell: "silent", window: true },
  { session: "b", project: "adisyon", status: "done", seconds: null, bell: "all", window: true },
  { session: "c", project: "sbypass", status: "working", seconds: 260, bell: "balloon", window: true },
  { session: "d", project: "cok-uzun-adli-bir-proje-klasoru-ornegi", status: "working", seconds: 3900, bell: "all", window: false },
  { session: "e", project: "deneme", status: "idle", seconds: null, bell: "all", window: false },
];

/** Whether an answer about the sessions is still to be shown, on a card that is `open` or not yet.
 *  `left`: the pointer is gone, so a card that opened now would do so behind its back. */
export const stillWanted = (open: boolean, left: boolean) => open || !left;

/** The rows in the `order` of the sessions as they were shown before, so that none moves away from
 *  under the pointer. New ones come last. */
export function steady(rows: Row[], order: string[]): Row[] {
  const before = order.flatMap((session) => rows.find((row) => row.session === session) ?? []);
  return [...before, ...rows.filter((row) => !order.includes(row.session))];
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
