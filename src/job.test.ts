import { expect, test } from "vitest";
import { JOB_FOR, Jobs } from "./job";

test("the_first_job_is_shown_at_once", () => {
  const jobs = new Jobs();
  expect(jobs.update("claude", "read", 0)).toBe(undefined);
  expect(jobs.shown).toBe("read");
});

test("every_picture_stays_three_seconds_and_the_latest_wish_wins", () => {
  const jobs = new Jobs();
  jobs.update("claude", "read", 1000);
  expect(jobs.update("claude", "edit", 1100)).toBe(JOB_FOR - 100);
  expect(jobs.update("claude", "run", 2000)).toBe(JOB_FOR - 1000);
  expect(jobs.update("claude", "run", 3999)).toBe(1);
  expect(jobs.shown).toBe("read");
  expect(jobs.update("claude", "run", 4000)).toBe(undefined);
  expect(jobs.shown).toBe("run");
  // Its own three seconds start with it.
  expect(jobs.update("claude", "web", 4001)).toBe(JOB_FOR - 1);
});

test("what_is_wanted_again_in_time_never_changes", () => {
  const jobs = new Jobs();
  jobs.update("claude", "read", 0);
  jobs.update("claude", "edit", 100);
  expect(jobs.update("claude", "read", 200)).toBe(undefined);
  expect(jobs.shown).toBe("read");
  // That did not prolong its time.
  expect(jobs.update("claude", "edit", JOB_FOR)).toBe(undefined);
  expect(jobs.shown).toBe("edit");
});

test("plain_work_between_two_jobs_does_not_flash_by", () => {
  const jobs = new Jobs();
  jobs.update("claude", "read", 0);
  expect(jobs.update("claude", null, 500)).toBe(JOB_FOR - 500);
  expect(jobs.shown).toBe("read");
  jobs.update("claude", null, 5000);
  expect(jobs.shown).toBe(null);
  expect(jobs.update("claude", "run", 5100)).toBe(JOB_FOR - 100);
  expect(jobs.shown).toBe(null);
});

test("fast_tools_change_the_picture_once_in_three_seconds_at_most", () => {
  const jobs = new Jobs();
  const all = ["read", "edit", null, "run", "web"] as const;
  const changes: number[] = [];
  let last = jobs.shown;
  for (let now = 0; now < 30_000; now += 70) {
    jobs.update("claude", all[(now / 70) % all.length], now);
    if (jobs.shown !== last) changes.push(now);
    last = jobs.shown;
  }
  expect(changes.length).toBeGreaterThan(5);
  for (let i = 1; i < changes.length; i++) expect(changes[i] - changes[i - 1]).toBeGreaterThanOrEqual(JOB_FOR);
});

test("anything_but_work_ends_it_at_once", () => {
  const jobs = new Jobs();
  jobs.update("claude", "read", 0);
  expect(jobs.update(null, "read", 10)).toBe(undefined);
  expect(jobs.shown).toBe(null);
  // Back at work there is nothing left of it to wait for.
  expect(jobs.update("claude", "run", 20)).toBe(undefined);
  expect(jobs.shown).toBe("run");
});

test("another_creature_shows_its_own_job_at_once", () => {
  const jobs = new Jobs();
  jobs.update("claude", "read", 0);
  jobs.update("agy", null, 10);
  expect(jobs.shown).toBe(null);
  jobs.update("claude", "web", 20);
  expect(jobs.shown).toBe("web");
});
