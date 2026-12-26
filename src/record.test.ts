import { expect, test } from "vitest";
import { recordLine } from "./lines";
import { ThrowRecord } from "./record";

/** A whole throw in steps of these lengths. */
function thrown(record: ThrowRecord, ...steps: number[]) {
  record.start();
  for (const step of steps) record.moved(step);
  return record.land();
}

const after = (best: number) => {
  const record = new ThrowRecord();
  record.learn(best);
  return record;
};

test("the_first_throw_is_saved_without_a_word", () => {
  const record = new ThrowRecord();
  expect(thrown(record, 700, 200)).toEqual({ distance: 900, beaten: false });
  expect(thrown(record, 901)).toEqual({ distance: 901, beaten: true });
});

test("only_a_longer_throw_is_a_record", () => {
  const record = after(900);
  expect(thrown(record, 899)).toBeUndefined();
  expect(thrown(record, 900.4)).toBeUndefined(); // the same in whole pixels
  expect(thrown(record, 900.6)).toEqual({ distance: 901, beaten: true });
  expect(thrown(record, 901)).toBeUndefined();
});

test("less_than_500_pixels_count_for_nothing", () => {
  const record = new ThrowRecord();
  expect(thrown(record, 499.4)).toBeUndefined();
  // Still the first one.
  expect(thrown(record, 500)).toEqual({ distance: 500, beaten: false });
});

test("the_way_adds_up_after_a_bounce", () => {
  expect(thrown(after(600), 400, -300)).toEqual({ distance: 700, beaten: true });
});

test("a_throw_that_was_cut_does_not_count", () => {
  const record = after(600);
  record.start();
  record.moved(2000);
  record.cut();
  record.moved(2000); // it still flies on, after a press or a crossing that failed
  expect(record.land()).toBeUndefined();
  expect(record.land()).toBeUndefined();
  // The next one starts from nothing.
  expect(thrown(record, 601)).toEqual({ distance: 601, beaten: true });
});

test("nothing_moves_the_record_back", () => {
  const record = after(900);
  thrown(record, 1000);
  record.learn(900); // told before the new one was saved
  expect(thrown(record, 950)).toBeUndefined();
  record.learn(1200);
  expect(thrown(record, 1100)).toBeUndefined();
});

test("the_distance_is_said_the_turkish_way", () => {
  expect(recordLine(3240)).toBe("3.240 piksel, yeni rekor!");
  expect(recordLine(640)).toBe("640 piksel, yeni rekor!");
});
