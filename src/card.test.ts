import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { FRESH } from "./balloon";
import { Card } from "./card";
import type { Screen } from "./motion";
import type { Row } from "./sessions";

/** As much of an element as the card needs. A click goes up through its parents, as on a page. */
class Fake {
  className = "";
  textContent = "";
  title = "";
  ariaLabel = "";
  innerHTML = "";
  hidden = false;
  style: Record<string, unknown> = {
    setProperty: (_: string, value: string) => (this.room = parseFloat(value)),
    removeProperty: () => (this.room = Infinity),
  };
  private room = Infinity;
  private scrolled = 0;
  parent: Fake | undefined;
  children: Fake[] = [];
  private listeners: [string, (event: unknown) => void][] = [];

  constructor(readonly tag: string) {}

  append(...children: Fake[]) {
    for (const child of children) child.parent = this;
    this.children.push(...children);
  }

  replaceChildren(...children: Fake[]) {
    this.children = [];
    this.append(...children);
  }

  addEventListener(type: string, listener: (event: unknown) => void) {
    this.listeners.push([type, listener]);
  }

  click() {
    this.send("click");
  }

  /** The button of the mouse goes down here. */
  down() {
    this.send("pointerdown");
  }

  private send(event: string) {
    for (let at: Fake | undefined = this; at; at = at.parent) {
      for (const [type, listener] of at.listeners) if (type === event) listener({ target: this });
    }
  }

  closest(tag: string): Fake | undefined {
    return this.tag === tag ? this : this.parent?.closest(tag);
  }

  // The list as card.css has it: rows of 28 pixels, 4 around them and a border of 2.
  offsetWidth = 380;
  get offsetHeight() {
    return Math.min(28 * this.children.length + 12, 236, this.room);
  }
  get clientHeight() {
    return this.offsetHeight - 4;
  }
  get scrollHeight() {
    return Math.max(28 * this.children.length + 8, this.clientHeight);
  }
  get scrollTop() {
    return Math.min(this.scrolled, this.scrollHeight - this.clientHeight);
  }
  set scrollTop(top: number) {
    this.scrolled = Math.max(0, top);
  }

  /** Everything of that class below it. */
  all(name: string): Fake[] {
    const below = this.children.flatMap((child) => child.all(name));
    return this.className.split(" ").includes(name) ? [this, ...below] : below;
  }
}

const row = (session: string, more: Partial<Row> = {}): Row =>
  ({ session, project: `p-${session}`, status: "approval", seconds: 60, bell: "all", window: true, cause: 1, ...more });

function card(rows: Row[]) {
  const [picked, rung] = [vi.fn(), vi.fn()];
  const made = new Card(picked, rung, () => {});
  made.show(rows);
  return { picked, rung, made, page: made.element as unknown as Fake };
}

beforeEach(() => {
  vi.stubGlobal("document", { createElement: (tag: string) => new Fake(tag), body: new Fake("body") });
  vi.stubGlobal("addEventListener", () => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test("the_bell_and_the_session_of_a_row_are_clicked_apart", () => {
  const { picked, rung, page } = card([row("a"), row("b")]);
  page.all("bell")[1].click();
  expect(rung.mock.calls).toEqual([["b"]]);
  expect(picked).not.toHaveBeenCalled();
  page.all("session")[0].click();
  expect(picked.mock.calls).toEqual([["a"]]);
  expect(rung).toHaveBeenCalledTimes(1);
});

test("the_second_click_of_a_double_click_on_the_balloon_does_nothing_on_the_card", () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { made, page, picked, rung } = card([row("a")]);
  const press = (name: string, wait = 0) => {
    const [button] = page.all(name);
    button.down();
    vi.advanceTimersByTime(wait);
    button.click();
  };
  const count = () => [picked.mock.calls.length, rung.mock.calls.length];
  made.hide();
  made.guard();
  vi.advanceTimersByTime(1000); // the app took its time to answer
  made.show([row("a")]);
  press("session");
  press("bell");
  vi.advanceTimersByTime(FRESH - 1);
  made.show([row("a")]); // asked again meanwhile
  press("session", 1000); // it is the press that came too soon
  expect(count()).toEqual([0, 0]);
  press("session");
  press("bell");
  expect(count()).toEqual([1, 1]);
  // Opened by a resting hand, it takes a click at once.
  made.hide();
  made.show([row("a")]);
  press("session");
  expect(count()).toEqual([2, 1]);
});

test("a_session_without_a_window_still_has_its_bell", () => {
  const { picked, rung, page } = card([row("a", { window: false })]);
  const [session] = page.all("session");
  expect(session.tag).not.toBe("button");
  session.click();
  expect(picked).not.toHaveBeenCalled();
  page.all("bell")[0].click();
  expect(rung.mock.calls).toEqual([["a"]]);
});

test("each_level_of_the_bell_says_so_and_looks_different", () => {
  const { page } = card([row("a"), row("b", { bell: "balloon" }), row("c", { bell: "silent" })]);
  const bells = page.all("bell");
  expect(bells.map((bell) => bell.tag)).toEqual(["button", "button", "button"]);
  expect(bells.map((bell) => bell.title)).toEqual(["Uyarılar açık", "Yalnızca balon", "Sessiz"]);
  expect(bells.map((bell) => bell.ariaLabel)).toEqual(["p-a: Uyarılar açık", "p-b: Yalnızca balon", "p-c: Sessiz"]);
  expect(new Set(bells.map((bell) => bell.innerHTML)).size).toBe(3);
});

test("a_new_level_is_drawn_though_nothing_else_changed", () => {
  const { made, page } = card([row("a")]);
  made.show([row("a", { bell: "silent" })]);
  expect(page.all("bell").map((bell) => bell.title)).toEqual(["Sessiz"]);
});

test("no_row_moves_while_the_card_is_open", () => {
  const { made, page } = card([row("a"), row("b"), row("c")]);
  const projects = () => page.all("project").map((name) => name.textContent);
  // The bell of `a` was clicked, and the app sorts it elsewhere now.
  made.show([row("d"), row("b"), row("c"), row("a", { bell: "balloon" })]);
  expect(projects()).toEqual(["p-d", "p-a", "p-b", "p-c"]);
  expect(page.all("bell")[1].title).toBe("Yalnızca balon");
  made.show([row("d"), row("c"), row("a")]);
  expect(projects()).toEqual(["p-d", "p-a", "p-b", "p-c"]); // `b` has ended
  // Opened anew, it has the order of the app.
  made.hide();
  made.show([row("d"), row("c"), row("a")]);
  expect(projects()).toEqual(["p-d", "p-c", "p-a"]);
});

test("a_silent_session_that_waits_is_marked", () => {
  const { page } = card([row("a", { bell: "silent" }), row("b"), row("c", { bell: "silent", status: "working" })]);
  expect(page.all("row").map((line) => line.className)).toEqual(["row unheard", "row", "row"]);
});

test("a_running_tool_is_told_with_its_own_time", () => {
  const texts = (page: Fake) => page.all("row").map((line) =>
    ["project", "status", "time"].map((name) => line.all(name)[0].textContent).join(" · "));
  const at = (name: string, seconds: number) => ({ status: "working" as const, seconds: 3600, running: { name, seconds } });
  const { made, page } = card([row("a", at("Bash", 725)), row("b", { ...at("", 0), running: null })]);
  expect(texts(page)).toEqual(["p-a · Bash · 12 dk", "p-b · çalışıyor · 1 sa 0 dk"]);
  expect(page.all("row").map((line) => line.className)).toEqual(["row", "row"]);
  // Nothing is drawn anew until the text changes, and no row moves for a tool.
  const [line] = page.all("row");
  made.show([row("b", { ...at("", 0), running: null }), row("a", at("Bash", 779))]);
  expect(page.all("row")[0]).toBe(line);
  made.show([row("b", at("Read", 12)), row("a", at("Bash", 780))]);
  expect(texts(page)).toEqual(["p-a · Bash · 13 dk", "p-b · Read · <1 dk"]);
  // Only at work: while it waits for an answer that is what counts, and an ended session does nothing.
  made.show([row("a", { ...at("Bash", 800), status: "approval", seconds: 5 })]);
  expect(texts(page)).toEqual(["p-a · onay bekliyor · <1 dk", "p-b · kapandı · "]);
});

const SCREEN: Screen = { height: 1080, left: 0, top: 0, right: 1920, bottom: 1032 };

/** Where each session's row is on screen, and the rectangle the card covers. */
function laid(made: Card, y: number, screen = SCREEN) {
  const area = made.place({ x: 900, y }, screen);
  const page = made.element as unknown as Fake;
  const [list] = page.children;
  const [x, top] = (page.style.transform as string).match(/-?[\d.]+/g)!.map(Number);
  expect([x, top]).toEqual([area.x, area.y]);
  expect(area.height).toBe(list.offsetHeight + parseFloat(page.style.paddingBottom as string));
  const at = new Map(list.children.map((line, index) =>
    [line.all("project")[0].textContent, top + 6 + 28 * index - list.scrollTop]));
  return { area, at };
}

test("rows_stay_where_they_are_on_screen_as_others_come_and_go", () => {
  // In the open, near the top of the screen, and with no room above at all.
  for (const y of [900, 200, 60]) {
    const { made } = card([row("a"), row("b"), row("c")]);
    const before = laid(made, y);
    let rows = [row("a"), row("b"), row("c")];
    for (let next = 0; next < 12; next += 1) {
      rows = [row(`n${next}`), ...rows.filter(({ session }) => next !== 5 || session !== "b")];
      made.show(rows);
      const { at, area } = laid(made, y);
      for (const [project, place] of before.at) expect(at.get(project), `${y} ${next}`).toBe(place);
      expect(area.x).toBe(before.area.x);
      expect(area.y).toBeGreaterThanOrEqual(8);
      expect(area.y + area.height).toBe(before.area.y + before.area.height); // still down to the creature
    }
  }
});

test("a_scrolled_list_stays_where_it_was_scrolled_to", () => {
  const rows = Array.from({ length: 12 }, (_, index) => row(`${index}`));
  const { made, page } = card(rows);
  const [list] = page.children;
  expect([list.scrollTop, laid(made, 900).at.get("p-0")]).toEqual([0, 900 - 12 - 236 + 6]);
  list.scrollTop = 40;
  const before = laid(made, 900);
  made.show([row("new"), ...rows.slice(1)]);
  const { at } = laid(made, 900);
  for (const [project, place] of before.at) expect(at.get(project)).toBe(place);
});

test("the_card_reaches_the_creature_without_moving_a_row", () => {
  const { made } = card([row("a"), row("b")]);
  const before = laid(made, 900);
  expect(before.area.y + before.area.height).toBe(900);
  // Another picture is less tall, or taller.
  for (const y of [925, 890]) {
    const { area, at } = laid(made, y);
    expect(at).toEqual(before.at);
    expect(area.y + area.height).toBeGreaterThanOrEqual(y);
  }
  // Another work area, or opened anew: it goes where it belongs now.
  expect(laid(made, 800, { ...SCREEN, bottom: 932 }).area.y).toBe(before.area.y - 100);
  made.hide();
  made.show([row("a"), row("b")]);
  expect(laid(made, 900).at).toEqual(before.at);
});

test("sessions_that_come_after_an_empty_card_are_shown_from_the_first", () => {
  const { made, page } = card([]);
  made.place({ x: 900, y: 900 }, SCREEN);
  made.show(Array.from({ length: 12 }, (_, index) => row(`${index}`)));
  expect(page.children[0].scrollTop).toBe(0);
});

test("an_ended_session_keeps_its_place_but_does_nothing", () => {
  const { made, page, picked, rung } = card([row("a", { bell: "silent" }), row("b")]);
  made.show([row("b")]);
  const [ended, other] = page.all("row");
  expect([ended.className, other.className]).toEqual(["row gone", "row"]);
  expect([ended.all("status")[0].textContent, ended.all("time")[0].textContent]).toEqual(["kapandı", ""]);
  expect(ended.all("bell")).toEqual([]);
  ended.all("session")[0].click();
  expect(ended.all("session")[0].tag).toBe("span");
  expect([picked.mock.calls, rung.mock.calls]).toEqual([[], []]);
  // It may only have been forgotten for a while.
  made.show([row("b"), row("a")]);
  expect(page.all("row").map((line) => line.className)).toEqual(["row", "row"]);
  expect(page.all("project").map((name) => name.textContent)).toEqual(["p-a", "p-b"]);
});

test("a long name is cut in its parts, but never in its number", () => {
  const parts = (project: string) => {
    const { page } = card([row("a", { project })]);
    const [name] = page.all("project");
    return name.children.length ? name.children.map((part) => [part.className, part.textContent]) : name.textContent;
  };
  expect(parts("portfolyo")).toBe("portfolyo");
  expect(parts("portfolyo 2")).toEqual([["part", "portfolyo"], ["number", " 2"]]);
  expect(parts("is/web")).toEqual([["part", "is"], ["part", "/web"]]);
  expect(parts("web · a/b")).toEqual([["part", "web"], ["part", " · a/b"]]);
  expect(parts("is/web · Ödeme 1")).toEqual([["part", "is"], ["part", "/web"], ["part", " · Ödeme"], ["number", " 1"]]);
});
