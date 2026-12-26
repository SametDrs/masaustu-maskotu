import { expect, test } from "vitest";
import { burst, Celebration, LASTS, smallBurst } from "./confetti";

const done = { mood: "done", stage: "bubble" } as const;
const long = { finish: 3, seconds: 601 };

test("a_long_job_is_celebrated_once", () => {
  const party = new Celebration();
  expect(party.due(done, true, long)).toBe(true);
  expect(party.due(done, true, long)).toBe(false);
  expect(party.due({ ...done, stage: "center" }, true, { ...long })).toBe(false);
  expect(party.due(done, true, { ...long, finish: 9 })).toBe(true);
  expect(party.due(done, true, long)).toBe(false);
});

test("only_a_shown_success_of_more_than_ten_minutes", () => {
  const party = new Celebration();
  expect(party.due(done, true, { ...long, seconds: 600 })).toBe(false);
  expect(party.due(done, true, null)).toBe(false); // also while the screen is locked
  expect(party.due({ ...done, mood: "failed" }, true, long)).toBe(false);
  expect(party.due({ ...done, stage: "calm" }, true, long)).toBe(false);
  expect(party.due(done, false, long)).toBe(false); // still on its way in
  // Shown after all.
  expect(party.due(done, true, long)).toBe(true);
});

test("the_pieces_are_removed_afterwards", () => {
  const added: any[] = [];
  const element = () => {
    const self = {
      className: "",
      children: [] as object[],
      style: { setProperty: () => {} } as any,
      append: (child: object) => self.children.push(child),
      remove: () => added.splice(added.indexOf(self), 1),
    };
    return self;
  };
  const host = { ownerDocument: { createElement: element }, append: (child: object) => added.push(child) };
  let after = () => {};
  let wait = 0;
  burst({ x: 100, y: 50 }, 80, host as any, (run, ms) => ((after = run), (wait = ms)));
  expect(added.length).toBe(1);
  expect(added[0].className).toBe("confetti");
  expect(added[0].children.length).toBeGreaterThan(10);
  expect(wait).toBe(LASTS);
  after();
  expect(added.length).toBe(0);

  burst({ x: 100, y: 50 }, 80, host as any, () => {});
  smallBurst({ x: 100, y: 50 }, 80, host as any);
  expect(added[1].children.length).toBeGreaterThan(0);
  expect(added[1].children.length).toBeLessThan(added[0].children.length);
});
