import { afterEach, beforeEach, expect, test, vi } from "vitest";
import {
  ago, bears, bellLabel, label, LEAVE, moor, newest, Press, SAMPLE, steady, Still, stillWanted, unheard, Visit,
  type Bell, type Status,
} from "./sessions";

test("time_is_told_in_minutes_and_hours", () => {
  const cases: [number, string][] = [
    [0, "<1 dk"],
    [59, "<1 dk"],
    [60, "1 dk"],
    [299, "4 dk"],
    [3599, "59 dk"],
    [3600, "1 sa 0 dk"],
    [3900, "1 sa 5 dk"],
    [90_000, "25 sa 0 dk"],
  ];
  for (const [seconds, text] of cases) expect(ago(seconds)).toBe(text);
});

test("every_status_has_its_words", () => {
  const cases: [Status, string][] = [
    ["working", "çalışıyor"],
    ["approval", "onay bekliyor"],
    ["question", "soru sordu"],
    ["done", "bitti"],
    ["failed", "hata verdi"],
    ["idle", "boşta"],
  ];
  for (const [status, text] of cases) expect(label({ status })).toBe(text);
});

test("every_level_of_the_bell_has_its_words", () => {
  const cases: [Bell, string][] = [
    ["all", "Uyarılar açık"],
    ["balloon", "Yalnızca balon"],
    ["silent", "Sessiz"],
  ];
  for (const [bell, text] of cases) expect(bellLabel({ bell })).toBe(text);
});

test("only_a_silent_session_that_waits_is_unheard", () => {
  const all: Status[] = ["approval", "question", "done", "failed", "working", "idle"];
  expect(all.filter((status) => unheard({ status, bell: "silent" }))).toEqual(["approval", "question"]);
  for (const bell of ["all", "balloon"] as const) expect(unheard({ status: "approval", bell })).toBe(false);
});

test("an_answer_opens_no_card_once_the_pointer_has_left", () => {
  expect(stillWanted(false, false)).toBe(true);
  expect(stillWanted(false, true)).toBe(false);
  // An open one is closed by its own timer, and until then it goes on.
  expect(stillWanted(true, true)).toBe(true);
});

test("the_order_holds_and_new_sessions_come_on_top", () => {
  const [a, b, c, d, e] = SAMPLE;
  const order = (rows: typeof SAMPLE, before: typeof SAMPLE) => steady(rows, before).map((row) => row.session);
  expect(order([b, a, c], [])).toEqual(["b", "a", "c"]);
  expect(order([e, d, c, b, a], [a, b, c])).toEqual(["e", "d", "a", "b", "c"]);
  expect(order([c, a], [a, b, c])).toEqual(["a", "b", "c"]);
  expect(steady([{ ...b, bell: "silent" }, a], [a, b])[1].bell).toBe("silent"); // as it is now
});

test("an_ended_session_is_marked_until_it_is_back", () => {
  const [a, b] = SAMPLE;
  const ended = steady([b], [a, b]);
  expect(ended).toEqual([{ ...a, status: "idle", seconds: null, window: false, gone: true }, b]);
  expect([label(ended[0]), unheard(ended[0])]).toEqual(["kapandı", false]);
  expect(steady([b], ended)).toEqual(ended);
  expect(steady([a, b], ended)).toEqual([a, b]);
});

test("a_summoned_card_stays_for_every_alert_that_was_there", () => {
  const rows = [4, 9, 7].map((cause) => ({ ...SAMPLE[0], cause }));
  const known = newest(rows, 4);
  expect(known).toBe(9);
  // Told anew or put on screen by a bell, all of them away from home.
  for (const cause of [4, 7, 9]) expect(bears(true, cause, known)).toBe(true);
  expect(bears(true, 10, known)).toBe(false); // it came later
  expect(bears(false, 10, known)).toBe(true); // only a balloon
  // The app has not told yet; and if it knows of nothing, there is still the one on screen.
  expect(bears(true, 10, Infinity)).toBe(true);
  expect(newest([], 4)).toBe(4);
});

test("a_card_that_nobody_summoned_stays_only_at_home", () => {
  expect([bears(false, 1, undefined), bears(true, 1, undefined)]).toEqual([true, false]);
});

test("the_card_is_moored_above_the_creature_inside_the_work_area", () => {
  const screen = { height: 1080, left: 0, top: 20, right: 1920, bottom: 1032 };
  const size = { width: 380, height: 68 };
  expect(moor({ x: 900, y: 900.5 }, size, screen)).toEqual({ x: 710, bottom: 888.5, room: 860 });
  expect(moor({ x: 50, y: 900 }, size, screen).x).toBe(8);
  expect(moor({ x: 1900, y: 900 }, size, screen).x).toBe(1532);
  // No room above: it covers the creature, and can only scroll.
  expect(moor({ x: 900, y: 60 }, size, screen)).toEqual({ x: 710, bottom: 96, room: 68 });
});

test("nothing_is_replaced_during_a_press", () => {
  const draw = vi.fn();
  const press = new Press<number>(draw);
  press.show(1);
  press.down();
  press.show(2);
  press.show(3);
  expect(draw.mock.calls).toEqual([[1]]);
  expect(press.up()).toBe(true);
  expect(draw.mock.calls).toEqual([[1], [3]]); // only the newest
  expect(press.up()).toBe(false);
  press.show(4);
  expect(draw).toHaveBeenLastCalledWith(4);
});

test("a_card_closed_during_a_press_shows_nothing_more", () => {
  const draw = vi.fn();
  const press = new Press<number>(draw);
  press.down();
  press.show(1);
  press.forget();
  expect(press.up()).toBe(false);
  expect(draw).not.toHaveBeenCalled();
  press.show(2); // open again
  expect(draw).toHaveBeenCalledTimes(1);
});

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

const still = () => {
  const rested = vi.fn();
  return { rested, hand: new Still(rested) };
};

test("a_hand_that_does_not_move_is_still_after_half_a_second", () => {
  const { rested, hand } = still();
  hand.move(10, 10);
  vi.advanceTimersByTime(499);
  hand.move(13, 10); // a tremble
  expect(rested).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  expect(rested).toHaveBeenCalledTimes(1);
  hand.move(12, 11);
  vi.advanceTimersByTime(5000);
  expect(rested).toHaveBeenCalledTimes(1); // told once
});

test("moving_starts_the_wait_again", () => {
  const { rested, hand } = still();
  hand.move(10, 10);
  vi.advanceTimersByTime(400);
  hand.move(14, 10);
  vi.advanceTimersByTime(499);
  expect(rested).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  expect(rested).toHaveBeenCalledTimes(1);
});

test("creeping_on_is_moving", () => {
  const { rested, hand } = still();
  for (let x = 0; x <= 20; x += 2) {
    hand.move(x, 0);
    vi.advanceTimersByTime(200);
  }
  expect(rested).not.toHaveBeenCalled();
});

test("leaving_stops_the_wait", () => {
  const { rested, hand } = still();
  hand.move(10, 10);
  vi.advanceTimersByTime(400);
  hand.leave();
  vi.advanceTimersByTime(5000);
  expect(rested).not.toHaveBeenCalled();
  hand.move(10, 10); // back at the same place
  vi.advanceTimersByTime(500);
  expect(rested).toHaveBeenCalledTimes(1);
});

test("after_a_press_the_hand_has_to_move_first", () => {
  const { rested, hand } = still();
  hand.move(10, 10);
  hand.spent(10, 10);
  hand.move(11, 10);
  vi.advanceTimersByTime(5000);
  expect(rested).not.toHaveBeenCalled();
  hand.move(20, 10);
  vi.advanceTimersByTime(500);
  expect(rested).toHaveBeenCalledTimes(1);
});

/** `over` stands for closing the card, which stops the wait. */
const visiting = () => {
  const over = vi.fn(() => visit.closed());
  const visit = new Visit(over);
  return { over, visit };
};

test("a_card_opened_after_the_pointer_has_left_closes_by_itself", () => {
  const { over, visit } = visiting();
  visit.here(100); // the press
  visit.left(200, false); // the creature walked away
  visit.opened(); // and then the click
  expect(visit.leaving).toBe(true);
  vi.advanceTimersByTime(LEAVE - 1);
  expect(over).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  expect(over).toHaveBeenCalledTimes(1);
  expect(visit.leaving).toBe(false);
  // The next one does so too, as long as nobody is back.
  visit.opened();
  vi.advanceTimersByTime(LEAVE);
  expect(over).toHaveBeenCalledTimes(2);
});

test("a_move_from_before_the_pointer_left_does_not_hold_the_card", () => {
  const { over, visit } = visiting();
  visit.here(100);
  visit.left(200, false);
  visit.here(199);
  visit.opened();
  visit.here(199);
  vi.advanceTimersByTime(LEAVE);
  expect(over).toHaveBeenCalledTimes(1);
});

test("a_card_stays_while_the_pointer_rests_and_on_the_way_from_the_creature_to_it", () => {
  const { over, visit } = visiting();
  visit.here(100);
  visit.opened();
  vi.advanceTimersByTime(60_000);
  // Leaving one and entering the other are the same move.
  visit.left(200, true);
  visit.here(200);
  vi.advanceTimersByTime(60_000);
  expect(over).not.toHaveBeenCalled();
  visit.left(300, true);
  vi.advanceTimersByTime(LEAVE - 1);
  visit.left(300 + LEAVE - 1, true); // told twice, the first time counts
  vi.advanceTimersByTime(1);
  expect(over).toHaveBeenCalledTimes(1);
});

test("nobody_there_since_the_start_holds_no_card", () => {
  const { over, visit } = visiting();
  visit.opened();
  vi.advanceTimersByTime(LEAVE);
  expect(over).toHaveBeenCalledTimes(1);
});
