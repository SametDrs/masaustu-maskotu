/** What the creature says once the phrase before it has had its time. */
export type Said = { text: string; time?: number };

export class Waiting {
  /** About something that has just happened: the next touch ends it. */
  landing: Said | undefined;
  /** Comes only once from the app, so it stays until it has had its whole time, however often
   *  something else cuts it off. */
  owed: Said | undefined;

  /** What to say now. */
  next(): Said | undefined {
    return this.landing ?? this.owed;
  }

  /** A phrase has had its whole time. */
  said(text: string) {
    if (text === this.owed?.text) this.owed = undefined;
  }
}
