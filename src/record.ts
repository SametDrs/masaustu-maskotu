/** The longest throw so far. It knows nothing of the page; lengths are in CSS pixels. */

/** A shorter throw counts for nothing. */
const LEAST = 500;

export class ThrowRecord {
  private best = 0; // none yet
  private way: number | undefined; // of the throw under way, unless it was cut

  /** What the app has saved. It may have been sent before the last record was. */
  learn(saved: number) {
    this.best = Math.max(this.best, saved);
  }

  start() {
    this.way = 0;
  }

  /** It flew this far sideways, to either side. */
  moved(by: number) {
    if (this.way !== undefined) this.way += Math.abs(by);
  }

  /** This throw does not count, even if it goes on. */
  cut() {
    this.way = undefined;
  }

  /** It is down. The new record, if it is one; `beaten`: there was one before. */
  land(): { distance: number; beaten: boolean } | undefined {
    const distance = Math.round(this.way ?? 0);
    this.way = undefined;
    if (distance < LEAST || distance <= this.best) return undefined;
    const beaten = this.best > 0;
    this.best = distance;
    return { distance, beaten };
  }
}
