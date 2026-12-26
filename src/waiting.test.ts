import { expect, test } from "vitest";
import { Waiting } from "./waiting";

const LOOK = { text: "sbypass sekmesine bak", time: 5000 };

test("what_is_owed_outlasts_a_touch_and_the_phrase_of_a_poke", () => {
  const waiting = new Waiting();
  waiting.owed = LOOK;
  waiting.landing = undefined; // a poke
  waiting.said("Ay!"); // which cut it off
  expect(waiting.next()).toEqual(LOOK);
  waiting.said("Ay!");
  expect(waiting.next()).toEqual(LOOK);
});

test("what_is_owed_is_said_once_for_its_whole_time", () => {
  const waiting = new Waiting();
  waiting.owed = LOOK;
  waiting.said(LOOK.text);
  expect(waiting.next()).toBeUndefined();
});

test("a_landing_comes_first_and_a_touch_ends_it", () => {
  const waiting = new Waiting();
  waiting.owed = LOOK;
  waiting.landing = { text: "Hop" };
  expect(waiting.next()).toEqual({ text: "Hop" });
  waiting.landing = undefined;
  expect(waiting.next()).toEqual(LOOK);
});
