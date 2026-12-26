import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Card } from "./card";
import type { Row } from "./sessions";

/** As much of an element as the card needs. A click goes up through its parents, as on a page. */
class Fake {
  className = "";
  textContent = "";
  title = "";
  ariaLabel = "";
  innerHTML = "";
  scrollTop = 0;
  hidden = false;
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
    for (let at: Fake | undefined = this; at; at = at.parent) {
      for (const [type, listener] of at.listeners) if (type === "click") listener({ target: this });
    }
  }

  /** Everything of that class below it. */
  all(name: string): Fake[] {
    const below = this.children.flatMap((child) => child.all(name));
    return this.className.split(" ").includes(name) ? [this, ...below] : below;
  }
}

const row = (session: string, more: Partial<Row> = {}): Row =>
  ({ session, project: `p-${session}`, status: "approval", seconds: 60, bell: "all", window: true, ...more });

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
afterEach(() => void vi.unstubAllGlobals());

test("the_bell_and_the_session_of_a_row_are_clicked_apart", () => {
  const { picked, rung, page } = card([row("a"), row("b")]);
  page.all("bell")[1].click();
  expect(rung.mock.calls).toEqual([["b"]]);
  expect(picked).not.toHaveBeenCalled();
  page.all("session")[0].click();
  expect(picked.mock.calls).toEqual([["a"]]);
  expect(rung).toHaveBeenCalledTimes(1);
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
  expect(projects()).toEqual(["p-a", "p-b", "p-c", "p-d"]);
  expect(page.all("bell")[0].title).toBe("Yalnızca balon");
  made.show([row("d"), row("c"), row("a")]);
  expect(projects()).toEqual(["p-a", "p-c", "p-d"]);
  // Opened anew, it has the order of the app.
  made.hide();
  made.show([row("d"), row("c"), row("a")]);
  expect(projects()).toEqual(["p-d", "p-c", "p-a"]);
});

test("a_silent_session_that_waits_is_marked", () => {
  const { page } = card([row("a", { bell: "silent" }), row("b"), row("c", { bell: "silent", status: "working" })]);
  expect(page.all("row").map((line) => line.className)).toEqual(["row unheard", "row", "row"]);
});
