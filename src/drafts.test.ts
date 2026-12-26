import { expect, test } from "vitest";
import { Drafts } from "./drafts";

/** Saves that land, or fail, when the test says so. */
function slow() {
  const saves: { keys: string[]; land: () => void; fail: () => void }[] = [];
  const drafts = new Drafts<"wake" | "hit">(
    (keys) => new Promise<void>((land, fail) => saves.push({ keys, land, fail })),
  );
  return { drafts, saves };
}

test("an_answer_older_than_the_latest_edit_does_not_overwrite_the_field", async () => {
  const { drafts, saves } = slow();
  drafts.edit("wake");
  const first = drafts.save()!;
  saves[0].land();
  await first;
  const answer = drafts.mark();
  drafts.edit("wake");
  expect(drafts.takes("wake", answer)).toBe(false);
  expect(drafts.takes("hit", answer)).toBe(true);
  // Also once the newer text has landed: the answer is still the older one.
  const second = drafts.save()!;
  saves[1].land();
  await second;
  expect(drafts.takes("wake", answer)).toBe(false);
  expect(drafts.takes("wake", drafts.mark())).toBe(true);
});

test("an_answer_asked_before_the_save_landed_does_not_overwrite_the_field", async () => {
  const { drafts, saves } = slow();
  drafts.edit("wake");
  const save = drafts.save()!;
  const answer = drafts.mark();
  saves[0].land();
  await save;
  expect(drafts.takes("wake", answer)).toBe(false);
});

test("only_what_was_edited_is_saved_and_only_once", () => {
  const { drafts, saves } = slow();
  expect(drafts.save()).toBeNull();
  drafts.edit("wake");
  drafts.save();
  expect(drafts.save()).toBeNull();
  drafts.edit("hit");
  drafts.save();
  expect(saves.map((save) => save.keys)).toEqual([["wake"], ["hit"]]);
});

test("a_failed_save_keeps_the_field_and_is_tried_again", async () => {
  const { drafts, saves } = slow();
  drafts.edit("wake");
  const save = drafts.save()!;
  saves[0].fail();
  await expect(save).rejects.toBeUndefined();
  expect(drafts.takes("wake", drafts.mark())).toBe(false);
  drafts.save();
  expect(saves[1].keys).toEqual(["wake"]);
});
