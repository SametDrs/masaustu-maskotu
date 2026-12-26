import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { above, Balloon, DEMO, FRESH, putOff, sameAlert, saying, type Said } from "./balloon";
import type { Screen, Stage } from "./motion";

const SCREEN: Screen = { height: 1080, left: 0, top: 20, right: 1920, bottom: 1032 };
const at = (stage: Stage, more = {}) =>
  ({ stage, text: stage === "calm" ? "" : "a bitti", session: "a", cause: 7, ...more });

test("only_a_balloon_that_does_something_takes_clicks", () => {
  const a = { session: "a", cause: 7 };
  expect(saying(at("bubble"), {})).toEqual({ text: "a bitti", click: a, later: a });
  expect(saying(at("sulk"), {})).toEqual({ text: "a bitti", click: a, later: a });
  // The summary tells of several sessions, so its button would not say which.
  expect(saying(at("center"), { summary: "a bekliyor, b bitti" })).toEqual({ text: "a bekliyor, b bitti", click: "card" });
  expect(saying(at("calm"), { hint: "Bana tıkla", phrase: "Merhaba" })).toEqual({ text: "Bana tıkla", click: "settings" });
  // Chat, a poked one's words and where to look all come as a phrase.
  expect(saying(at("calm"), { phrase: "a sekmesine bak" })).toEqual({ text: "a sekmesine bak" });
  expect(saying(at("calm"), {}).text).toBe("");
});

test("the_demo_is_clicked_but_not_put_off", () => {
  const said = saying(at("center", { session: DEMO }), {});
  expect([said.click, said.later]).toEqual([{ session: DEMO, cause: 7 }, undefined]);
  expect(putOff(at("center", { session: DEMO }))).toBeUndefined();
});

test("only_an_alert_can_be_put_off", () => {
  expect(putOff(at("bubble"))).toEqual({ session: "a", cause: 7 });
  expect(putOff(at("calm"))).toBeUndefined();
  expect(putOff(at("bubble", { session: null }))).toBeUndefined();
});

test("a_later_alert_of_the_same_session_is_another_one", () => {
  const a = { session: "a", cause: 7 };
  expect(sameAlert(a, { ...a })).toBe(true);
  expect(sameAlert(a, { ...a, cause: 8 })).toBe(false);
  expect(sameAlert(a, { ...a, session: "b" })).toBe(false);
  expect(sameAlert(a, undefined)).toBe(false);
});

test("the_balloon_stays_inside_the_work_area", () => {
  const size = { width: 200, height: 40 };
  expect(above({ x: 900, y: 500 }, size, SCREEN)).toEqual({ x: 800, y: 448 });
  expect(above({ x: 10, y: 500 }, size, SCREEN).x).toBe(8);
  expect(above({ x: 1900, y: 500 }, size, SCREEN).x).toBe(1712);
  expect(above({ x: 900, y: 50 }, size, SCREEN).y).toBe(28);
});

/** As much of an element as the balloon needs. */
class Fake {
  textContent = "";
  ariaLabel = "";
  hidden = false;
  style = { transform: "" };
  classes = new Set<string>();
  classList = { toggle: (name: string, on: boolean) => void (on ? this.classes.add(name) : this.classes.delete(name)) };
  children: Fake[] = [];
  listeners = new Map<string, (event: unknown) => void>();
  append(...children: Fake[]) {
    this.children.push(...children);
  }
  addEventListener(type: string, listener: (event: unknown) => void) {
    this.listeners.set(type, listener);
  }
  // As wide as its words, and as the button beside them.
  get offsetWidth() {
    return 10 * this.children[0].textContent.length + (this.children[1].hidden ? 0 : 80);
  }
  offsetHeight = 40;
}

const page = new Map<string, () => void>();
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  vi.stubGlobal("document", { createElement: () => new Fake() });
  vi.stubGlobal("addEventListener", (type: string, listener: () => void) => page.set(type, listener));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const A = saying(at("bubble"), {});
const B = saying(at("bubble", { session: "b", cause: 9, text: "b bitti" }), {});

function balloon() {
  const [clicked, snoozed] = [vi.fn(), vi.fn()];
  const element = new Fake();
  let now: Said | undefined;
  let x = 900;
  const draw = () => made.show(now, { x, y: 500 }, SCREEN);
  const made = new Balloon(element as unknown as HTMLElement, clicked, snoozed, draw);
  const [words, button] = element.children;
  return {
    made, element, words, button, clicked, snoozed,
    /** What the page does for every change. */
    say(said: Said | undefined, to = x) {
      [now, x] = [said, to];
      return draw();
    },
    settle: () => vi.advanceTimersByTime(FRESH),
    down: (target: Fake, button = 0) => element.listeners.get("pointerdown")!({ target, button }),
    /** The button is let go over `target`, or outside the balloon. The click goes to what holds both ends
     *  of the press. */
    up(target?: Fake, holder = target) {
      if (target) element.listeners.get("pointerup")!({ target });
      page.get("pointerup")!();
      if (target) element.listeners.get("click")!({ target: holder });
      vi.advanceTimersByTime(0);
    },
  };
}

test("the_rectangle_is_that_of_a_useful_balloon_and_follows_it", () => {
  const { say, element, button } = balloon();
  expect(say(undefined)).toBeNull();
  expect(say(A)).toEqual({ x: 825, y: 448, width: 150, height: 40 });
  expect(say(A, 700)).toEqual({ x: 625, y: 448, width: 150, height: 40 });
  expect(element.style.transform).toBe("translate(625px, 448px)");
  expect([element.classes.has("useful"), button.hidden]).toEqual([true, false]);
  // Chat is seen, and clicked through.
  expect(say({ text: "Merhaba" })).toBeNull();
  expect([element.hidden, element.classes.has("useful"), button.hidden]).toEqual([false, false, true]);
  say(A);
  expect(say({ text: "" })).toBeNull();
  expect(element.hidden).toBe(true);
});

test("the_button_puts_off_and_the_rest_is_a_click_on_the_creature", () => {
  const { say, settle, down, up, words, button, element, clicked, snoozed } = balloon();
  say(A);
  settle();
  down(button);
  up(button);
  expect([snoozed.mock.calls, clicked.mock.calls]).toEqual([[[A.later]], []]);
  for (const target of [words, element]) {
    down(target);
    up(target);
  }
  expect([snoozed.mock.calls.length, clicked.mock.calls]).toEqual([1, [[A.click], [A.click]]]);
  say({ text: "özet", click: "card" });
  settle();
  down(words);
  up(words);
  expect(clicked).toHaveBeenLastCalledWith("card");
});

test("a_press_let_go_elsewhere_or_with_another_button_is_no_click", () => {
  const { say, settle, down, up, button, element, clicked, snoozed } = balloon();
  say(A);
  settle();
  down(button);
  up(element); // the click goes to what holds both
  down(button);
  up();
  down(element, 2);
  up(element);
  up(button); // pressed on something else
  expect([clicked.mock.calls, snoozed.mock.calls]).toEqual([[], []]);
});

test("a_press_on_one_part_let_go_on_the_other_is_no_click", () => {
  const { say, settle, down, up, words, button, element, clicked, snoozed } = balloon();
  say(A);
  settle();
  for (const [from, to] of [[words, button], [element, button], [button, words], [button, element]]) {
    down(from);
    up(to, element);
  }
  expect([clicked.mock.calls, snoozed.mock.calls]).toEqual([[], []]);
  // The words and the rim around them are one part.
  down(words);
  up(element, element);
  expect(clicked.mock.calls).toEqual([[A.click]]);
});

test("nothing_moves_or_changes_during_a_press", () => {
  const { say, settle, down, up, words, button, snoozed } = balloon();
  const before = say(A);
  settle();
  down(button);
  expect(say(B, 300)).toEqual(before);
  expect(words.textContent).toBe("a bitti");
  up(button);
  expect(snoozed.mock.calls).toEqual([[A.later]]); // never `b`
  expect(words.textContent).toBe("b bitti");
  // The alert is over meanwhile.
  settle();
  down(button);
  expect(say({ text: "" }, 300)).not.toBeNull();
  up(button);
  expect(snoozed).toHaveBeenLastCalledWith(B.later);
  expect(say({ text: "" })).toBeNull();
});

test("hiding_ends_a_press_at_once", () => {
  const { say, settle, down, up, button, element, snoozed } = balloon();
  say(A);
  settle();
  down(button);
  expect(say(undefined)).toBeNull();
  expect(element.hidden).toBe(true);
  up(button);
  expect(snoozed).not.toHaveBeenCalled();
  expect(say(undefined)).toBeNull();
});

test("a_press_whose_end_nobody_tells_does_not_hold_the_balloon", () => {
  const { made, say, settle, down, button, element } = balloon();
  say(A);
  settle();
  down(button);
  say({ text: "" });
  expect(element.hidden).toBe(false);
  made.release(); // the cursor is off the window
  expect(element.hidden).toBe(true);
});

test("the_second_click_of_a_double_click_does_not_reach_the_next_alert", () => {
  const { say, settle, down, up, words, button, clicked, snoozed } = balloon();
  say(A);
  settle();
  down(button);
  up(button);
  say(B);
  vi.advanceTimersByTime(FRESH - 1);
  for (const target of [button, words]) {
    down(target);
    up(target);
  }
  expect([clicked.mock.calls, snoozed.mock.calls]).toEqual([[], [[A.later]]]);
  // The words alone, and the way it goes, change nothing.
  say({ ...B, text: "b bitti (+1)" }, 500);
  vi.advanceTimersByTime(1);
  down(button);
  up(button);
  expect(snoozed).toHaveBeenLastCalledWith(B.later);
});
