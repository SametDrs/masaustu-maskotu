import { expect, test } from "vitest";
import { unusableNotes } from "./unusable";

test("only_mascots_that_cannot_be_shown_are_told_with_their_reason", () => {
  const good = { id: "m-0000000000000001", name: "İyi", unusable: null };
  const bad = { id: "m-0000000000000002", name: "Eski", unusable: "Dosya 5 MB sınırını aşıyor." };
  expect(unusableNotes([])).toEqual([]);
  expect(unusableNotes([good])).toEqual([]);
  expect(unusableNotes([good, bad])).toEqual(["Eski kullanılamıyor. Dosya 5 MB sınırını aşıyor."]);
});
