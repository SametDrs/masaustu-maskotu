/** How many edits of each field had been saved when an answer was asked for. */
export type Mark<K> = ReadonlyMap<K, number>;

/** Keeps track of the fields the user edits, so that only those are saved and no older answer
 *  overwrites them. */
export class Drafts<K> {
  private edited = new Map<K, number>();
  private sent = new Map<K, number>();
  private landed = new Map<K, number>();

  constructor(private send: (keys: K[]) => Promise<unknown>) {}

  edit(key: K) {
    this.edited.set(key, (this.edited.get(key) ?? 0) + 1);
  }

  /** Sends what has not been sent yet, at once: the window may be closing. Null if there is nothing. */
  save(): Promise<void> | null {
    const due = [...this.edited].filter(([key, count]) => count !== this.sent.get(key));
    if (due.length === 0) return null;
    for (const [key, count] of due) this.sent.set(key, count);
    return this.send(due.map(([key]) => key)).then(
      () => {
        for (const [key, count] of due) this.landed.set(key, Math.max(count, this.landed.get(key) ?? 0));
      },
      (error) => {
        // Still unsaved, so the next save takes them along.
        for (const [key, count] of due) if (this.sent.get(key) === count) this.sent.delete(key);
        throw error;
      },
    );
  }

  /** To be taken when an answer is asked for. */
  mark(): Mark<K> {
    return new Map(this.landed);
  }

  /** Whether that answer knows the latest edit of the field. */
  takes(key: K, mark: Mark<K>) {
    return (mark.get(key) ?? 0) === (this.edited.get(key) ?? 0);
  }
}
