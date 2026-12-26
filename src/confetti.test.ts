import { expect, test } from "vitest";
import { burst, Celebration, LASTS } from "./confetti";

const done = { mood: "done", stage: "bubble", alert: 3 } as const;

test("a_long_job_is_celebrated_once", () => {
  const party = new Celebration();
  expect(party.due(done, true, 601)).toBe(true);
  expect(party.due(done, true, 601)).toBe(false);
  expect(party.due({ ...done, stage: "center" }, true, 601)).toBe(false);
  expect(party.due({ ...done, alert: 9 }, true, 601)).toBe(true);
  expect(party.due(done, true, 601)).toBe(false);
});

test("only_a_shown_success_of_more_than_ten_minutes", () => {
  const party = new Celebration();
  expect(party.due(done, true, 600)).toBe(false);
  expect(party.due(done, true, null)).toBe(false);
  expect(party.due({ ...done, mood: "failed" }, true, 3600)).toBe(false);
  expect(party.due({ ...done, stage: "calm" }, true, 3600)).toBe(false);
  expect(party.due(done, false, 3600)).toBe(false);
  // Shown after all.
  expect(party.due(done, true, 3600)).toBe(true);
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
});
