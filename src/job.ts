/** Which picture the creature works with, and for how long at least. It knows nothing of the page. */

/** The work there is a picture for; null is plain work. */
export type Job = "read" | "edit" | "run" | "web";

/** Every picture at work stays this long, in milliseconds: tools can be over in no time. */
export const JOB_FOR = 3000;

export class Jobs {
  /** What the creature is at, as far as the page shows it. */
  shown: Job | null = null;
  private agent: string | null = null; // whose creature works; null: none does
  private since = 0;

  /** Follows what is wanted now. When something else has to have its time first, it gives how long
   *  that is; ask again then, with what is wanted by that time. `agent`: null while nobody works. */
  update(agent: string | null, wanted: Job | null, now: number): number | undefined {
    // Coming to work, and as another creature, there is nothing to wait for.
    const fresh = agent !== this.agent;
    this.agent = agent;
    if (agent === null) wanted = null;
    if (!fresh) {
      if (wanted === this.shown) return undefined;
      const left = this.since + JOB_FOR - now;
      if (left > 0) return left;
    }
    this.shown = wanted;
    this.since = now;
    return undefined;
  }
}
