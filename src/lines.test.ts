import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { BACK, clean, LINES, type Occasion, Shake, Speaker, TIMED, wakeAfter } from "./lines";

const MINUTE = 60_000;

describe("speaker", () => {
  test("never_twice_in_a_row", () => {
    for (const random of [() => 0, () => 0.5, () => 0.999999, Math.random]) {
      const speaker = new Speaker(random);
      const last: Partial<Record<Occasion, string>> = {};
      for (let i = 0; i < 100; i++) {
        // Also with other occasions in between.
        for (const occasion of Object.keys(LINES) as Occasion[]) {
          const line = speaker.line(occasion);
          expect(LINES[occasion]).toContain(line);
          expect(line).not.toBe(last[occasion]);
          last[occasion] = line;
        }
      }
    }
  });

  test("a_return_has_lines_of_its_own", () => {
    const speaker = new Speaker();
    let last = "";
    for (let i = 0; i < 100; i++) {
      const line = speaker.line("back");
      expect(BACK).toContain(line);
      expect(line).not.toBe(last);
      last = line;
    }
  });

  test("every_line_gets_its_turn", () => {
    const steps = Array.from({ length: 100 }, (_, i) => (i * 37 % 100) / 100);
    let at = 0;
    const speaker = new Speaker(() => steps[at++ % steps.length]);
    for (const occasion of Object.keys(LINES) as Occasion[]) {
      const said = new Set(Array.from({ length: 200 }, () => speaker.line(occasion)));
      expect([...said].sort()).toEqual([...LINES[occasion]].sort());
    }
  });
});

describe("own lines", () => {
  const all = (occasion: Occasion, own: string[], hour?: number) => {
    let at = 0;
    const speaker = new Speaker(() => ((at++ * 37) % 100) / 100);
    return new Set(Array.from({ length: 300 }, () => speaker.line(occasion, own, hour)));
  };

  test("are_added_to_the_built_in_ones", () => {
    for (const occasion of Object.keys(LINES) as Occasion[]) {
      expect(all(occasion, ["Benim sözüm"])).toEqual(new Set([...LINES[occasion], "Benim sözüm"]));
    }
  });

  test("never_twice_in_a_row_even_if_it_is_built_in_too", () => {
    const speaker = new Speaker(() => 0);
    let last = "";
    for (let i = 0; i < 20; i++) {
      const line = speaker.line("hit", [LINES.hit[0], LINES.hit[0]]);
      expect(line).not.toBe(last);
      last = line;
    }
  });

  test("the_hour_adds_waking_lines", () => {
    const { night, morning } = TIMED;
    for (const [hours, extra] of [[[0, 4], night], [[6, 9], morning], [[5, 10, 14, 23], []]] as const) {
      for (const hour of hours) expect(all("wake", [], hour)).toEqual(new Set([...LINES.wake, ...extra]));
    }
    expect(all("hit", [], 2)).toEqual(new Set(LINES.hit));
    expect(night.length).toBeGreaterThan(0);
    expect(morning.length).toBeGreaterThan(0);
  });
});

describe("clean", () => {
  test("trims_and_drops_blank_lines", () => {
    expect(clean("  bir \r\n\n   \niki\t")).toEqual({ lines: ["bir", "iki"], shortened: 0, dropped: 0 });
  });

  test("keeps_twenty_lines", () => {
    const text = Array.from({ length: 23 }, (_, i) => `${i}`).join("\n\n");
    const { lines, dropped } = clean(text);
    expect([lines.length, lines[19], dropped]).toEqual([20, "19", 3]);
  });

  test("counts_characters_not_units", () => {
    expect(clean("🐢".repeat(80))).toEqual({ lines: ["🐢".repeat(80)], shortened: 0, dropped: 0 });
    expect(clean("ş".repeat(81) + "\n" + "🐢".repeat(81))).toEqual({
      lines: ["ş".repeat(80), "🐢".repeat(80)], shortened: 2, dropped: 0,
    });
  });
});

describe("shake", () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  /** Goes from one spot to the next in small moves, `ms` for each way. Tells how often it was a shake. */
  const moves = (shake: Shake, spots: number[], ms: number, heard = true) => {
    let shaken = 0;
    for (let i = 1; i < spots.length; i++) {
      for (let part = 1; part <= 10; part++) {
        vi.advanceTimersByTime(ms / 10);
        if (shake.add(spots[i - 1] + ((spots[i] - spots[i - 1]) * part) / 10, Date.now(), heard)) shaken++;
      }
    }
    return shaken;
  };
  const held = (x: number) => {
    const shake = new Shake();
    shake.press();
    shake.add(x, Date.now());
    return shake;
  };

  test("four_turns_shake_once_per_press", () => {
    const shake = held(500);
    expect(moves(shake, [500, 600, 500, 600, 500], 200)).toBe(0); // three turns
    expect(moves(shake, [500, 600], 200)).toBe(1);
    expect(moves(shake, [600, 500, 600, 500, 600, 500, 600], 100)).toBe(0);
    shake.press();
    expect(moves(shake, [600, 500, 600, 500, 600, 500], 200)).toBe(1);
  });

  test("slow_turns_do_not_shake", () => {
    expect(moves(held(500), [500, 600, 500, 600, 500, 600, 500, 600], 400)).toBe(0);
  });

  test("short_ways_do_not_shake", () => {
    expect(moves(held(500), [500, 559, 500, 559, 500, 559, 500, 559], 50)).toBe(0);
    // Nor do they end a long one.
    expect(moves(held(0), [0, 100, 60, 200, 160, 300, 260, 400, 360, 500], 50)).toBe(0);
  });

  test("around_the_spot_where_it_was_pressed", () => {
    expect(moves(held(500), [500, 540, 460, 540, 460, 540, 460, 540], 100)).toBe(1);
  });

  test("while_nobody_listens_it_only_keeps_count", () => {
    const shake = held(500);
    expect(moves(shake, [500, 600, 500, 600, 500, 600, 500], 100, false)).toBe(0);
    expect(moves(shake, [500, 600], 100)).toBe(1); // still shaken as somebody does
    expect(moves(shake, [600, 500, 600, 500, 600, 500, 600], 100)).toBe(0);
  });

  test("what_it_missed_makes_no_turn", () => {
    const shake = held(500);
    moves(shake, [500, 600], 100);
    moves(shake, [600, 100], 100, false); // one turn
    expect(moves(shake, [100, 0, 100, 0], 100)).toBe(0); // two more
    expect(moves(shake, [0, 100], 100)).toBe(1);
  });

  test("another_monitor_is_no_turn", () => {
    const shake = held(1500);
    expect(moves(shake, [1500, 1800, 1700, 1800, 1700], 100)).toBe(0); // three turns
    shake.rebase((x) => (x - 1920) / 1.5);
    const over = (x: number) => (x - 1920) / 1.5;
    expect(moves(shake, [1700, 1600, 1500].map(over), 100)).toBe(0); // the same way on
    expect(moves(shake, [1500, 1600].map(over), 100)).toBe(1);
  });
});

test("wakes_between_1_and_3_minutes", () => {
  expect(wakeAfter(0)).toBe(1 * MINUTE);
  expect(wakeAfter(0.5)).toBe(2 * MINUTE);
  expect(wakeAfter(0.999999)).toBeLessThan(3 * MINUTE);
  expect(wakeAfter(0.999999)).toBeGreaterThan(2.9 * MINUTE);
});
