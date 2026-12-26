import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { bearsMenu, items, Menu, RightClick, type State } from "./menu";
import type { Screen } from "./motion";

const A = { session: "a", cause: 7 };
const B = { session: "b", cause: 9 };
const labels = (now: State, first = now) => items(now, first).map((item) => item.label + (item.gone ? " (soluk)" : ""));
const REST = ["Ayarlar", "5 dakika sustur", "30 dakika sustur", "Ben açana kadar gizle"];

test("the_rows_and_their_order", () => {
  expect(labels({ alert: undefined, muted: false })).toEqual([...REST, "Çık"]);
  expect(labels({ alert: A, muted: false })).toEqual(["3 dk sonra hatırlat", ...REST, "Çık"]);
  expect(labels({ alert: undefined, muted: true })).toEqual([...REST, "Susturmayı bitir", "Çık"]);
});

test("no_row_is_ever_for_another_alert", () => {
  const first = { alert: A, muted: false };
  expect(labels({ alert: { ...A }, muted: false }, first)[0]).toBe("3 dk sonra hatırlat");
  for (const alert of [undefined, B, { ...A, cause: 8 }]) {
    expect(labels({ alert, muted: false }, first)).toEqual([...REST, "Çık"]);
  }
});

test("a_mute_that_begins_or_ends_moves_no_row", () => {
  expect(labels({ alert: undefined, muted: false }, { alert: undefined, muted: true }))
    .toEqual([...REST, "Susturmayı bitir (soluk)", "Çık"]);
  expect(labels({ alert: undefined, muted: true }, { alert: undefined, muted: false })).toEqual([...REST, "Çık"]);
});

test("it_stays_unless_hidden_or_another_alert_calls_the_creature_away", () => {
  expect(bearsMenu(true, { stage: "calm", cause: 0 }, 0)).toBe(true);
  expect(bearsMenu(true, { stage: "bubble", cause: 9 }, 7)).toBe(true);
  expect(bearsMenu(true, { stage: "sulk", cause: 7 }, 7)).toBe(true); // the one it opened with goes on
  expect(bearsMenu(true, { stage: "center", cause: 9 }, 7)).toBe(false);
  expect(bearsMenu(true, { stage: "center", cause: 9 }, 0)).toBe(false);
  expect(bearsMenu(false, { stage: "calm", cause: 0 }, 0)).toBe(false);
});

test("only_a_right_click_by_itself_opens_it", () => {
  const click = new RightClick();
  click.down(2, 2, false);
  expect(click.up(false)).toBe(true);
  expect(click.up(false)).toBe(false); // from the keyboard, or a long touch
  // During a left hold, whichever is let go first.
  click.down(0, 1, true);
  click.down(2, 3, true);
  expect(click.up(true)).toBe(false);
  click.down(2, 3, true);
  expect(click.up(false)).toBe(false);
  // The app may know of the hold's end before the page sees the button up.
  click.down(2, 3, false);
  expect(click.up(false)).toBe(false);
  // The left one joins in.
  click.down(2, 2, false);
  click.down(0, 3, true);
  expect(click.up(false)).toBe(false);
});

/** As much of an element as the menu needs. */
class Fake {
  id = "";
  className = "";
  textContent = "";
  hidden = false;
  disabled = false;
  style: Record<string, string> = {};
  children: Fake[] = [];
  listeners = new Map<string, () => void>();
  append(...children: Fake[]) {
    this.children.push(...children);
  }
  replaceChildren(...children: Fake[]) {
    this.children = children;
  }
  addEventListener(type: string, listener: () => void) {
    this.listeners.set(type, listener);
  }
  click() {
    if (!this.disabled) this.listeners.get("click")!();
  }
  // The list as menu.css has it: rows of 28 pixels, 4 around them and a border of 2.
  offsetWidth = 190;
  get offsetHeight() {
    return 28 * this.children.length + 12;
  }
}

const page = new Map<string, () => void>();
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("document", { createElement: () => new Fake(), body: new Fake() });
  vi.stubGlobal("addEventListener", (type: string, listener: () => void) => page.set(type, listener));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const SCREEN: Screen = { height: 1080, left: 0, top: 0, right: 1920, bottom: 1032 };

function opened(state: State) {
  const [chosen, late] = [vi.fn(), vi.fn()];
  const menu = new Menu(chosen, late);
  menu.show(state);
  const [list] = (menu.element as unknown as Fake).children;
  return {
    menu, chosen, late,
    row: (label: string) => list.children.find((row) => row.textContent === label),
    texts: () => list.children.map((row) => row.textContent),
    /** Where each row is on screen. */
    places(y = 900, x = 900) {
      const area = menu.place({ x, y }, SCREEN);
      return { area, at: new Map(list.children.map((row, index) => [row.textContent, area.y + 6 + 28 * index])) };
    },
    down: () => list.listeners.get("pointerdown")!(),
    up() {
      page.get("pointerup")!();
      vi.advanceTimersByTime(0);
    },
  };
}

test("a_row_says_what_was_chosen_and_for_which_alert", () => {
  const { chosen, row } = opened({ alert: A, muted: true });
  for (const label of ["3 dk sonra hatırlat", ...REST, "Susturmayı bitir", "Çık"]) row(label)!.click();
  expect(chosen.mock.calls).toEqual([
    ["snooze", A], ["settings", undefined], ["mute5", undefined], ["mute30", undefined], ["hide", undefined],
    ["unmute", undefined], ["quit", undefined],
  ]);
});

test("no_row_moves_while_it_is_open", () => {
  const { menu, places, texts, row, chosen } = opened({ alert: undefined, muted: true });
  const before = places();
  const stay = () => {
    const { at, area } = places();
    for (const [label, place] of before.at) expect(at.get(label), label).toBe(place);
    expect(area.y + area.height).toBe(900); // still down to the creature
  };
  menu.show({ alert: A, muted: true });
  expect(texts()[0]).toBe("3 dk sonra hatırlat");
  stay();
  menu.show({ alert: B, muted: true });
  expect(texts()[0]).toBe("Ayarlar");
  stay();
  menu.show({ alert: undefined, muted: false });
  stay();
  row("Susturmayı bitir")!.click();
  expect(chosen).not.toHaveBeenCalled();
});

test("a_pressed_row_stays_until_the_click", () => {
  const { menu, chosen, late, row, texts, down, up } = opened({ alert: A, muted: false });
  const pressed = row("3 dk sonra hatırlat")!;
  down();
  menu.show({ alert: B, muted: false });
  expect(row("3 dk sonra hatırlat")).toBe(pressed);
  pressed.click();
  expect(chosen.mock.calls).toEqual([["snooze", A]]);
  up();
  expect(late).toHaveBeenCalledTimes(1);
  menu.show({ alert: B, muted: false });
  expect(texts()[0]).toBe("Ayarlar");
  up(); // of a press somewhere else
  expect(late).toHaveBeenCalledTimes(1);
});

test("it_opens_anew_after_it_closed_during_a_press", () => {
  const { menu, down, texts } = opened({ alert: A, muted: false });
  down();
  menu.hide();
  expect([menu.open, menu.element.hidden, texts()]).toEqual([false, true, []]);
  menu.show({ alert: B, muted: true });
  expect([menu.open, texts()[0], texts().length]).toEqual([true, "3 dk sonra hatırlat", 7]);
});

test("it_stays_on_screen_and_reaches_the_creature", () => {
  const state = { alert: A, muted: true };
  for (const [x, y] of [[900, 936], [48, 936], [1872, 936], [960, 388], [960, 60]]) {
    const { places } = opened(state);
    const { area } = places(y, x);
    expect(area.x).toBeGreaterThanOrEqual(8);
    expect(area.x + area.width).toBeLessThanOrEqual(1912);
    expect(area.y).toBeGreaterThanOrEqual(8);
    expect(area.y + area.height).toBeGreaterThanOrEqual(y);
    // Another picture is less tall: the rows stay, the foot follows.
    expect(places(y + 25, x).area.y).toBe(area.y);
    expect(places(y + 25, x).area.height).toBeGreaterThanOrEqual(y + 25 - area.y);
  }
});
