import { beforeEach, expect, test, vi } from "vitest";
import type { Job } from "./job";

/** The mascot folders, by id: which pictures there are, with what is in them. */
let folders: Record<string, Record<string, string>>;
/** How many of the next reads fail, and how many there were. */
let failing = 0;
let reads = 0;
vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  // As the app answers: a missing picture with `work`, a missing mascot with nothing.
  invoke: async (_: string, { mascot, mood }: { mascot: string; mood: string }) => {
    reads++;
    if (failing > 0) {
      failing--;
      throw "okunamadı";
    }
    const file = folders[mascot]?.[mood] ?? folders[mascot]?.work;
    return new Uint8Array(file === undefined ? [] : [0, ...new TextEncoder().encode(file)]).buffer;
  },
}));

const JOBS: Job[] = ["read", "edit", "run", "web"];
let mascotUrl: typeof import("./mascot").mascotUrl;
beforeEach(async () => {
  failing = reads = 0;
  vi.resetModules(); // it remembers every picture
  ({ mascotUrl } = await import("./mascot"));
});

test("a_mascot_without_a_picture_of_its_job_keeps_the_very_one_of_its_work", async () => {
  folders = { "m-0123456789abcdef": { work: "w", wait: "a" }, benim: { work: "w", run: "r" } };
  for (const mascot of ["m-0123456789abcdef", "benim"]) {
    const work = await mascotUrl(mascot, "work");
    expect(work).toMatch(/^blob:/);
    for (const job of JOBS) {
      const url = await mascotUrl(mascot, job);
      if (folders[mascot][job]) expect(url).toMatch(/^blob:/);
      expect(url === work, `${mascot} ${job}`).toBe(!folders[mascot][job]);
    }
  }
});

test("built_in_mascots_have_a_picture_of_every_job", async () => {
  folders = {};
  for (const job of JOBS) {
    expect(await mascotUrl("pitir", job)).toBe(`/pitir/${job}.svg`);
    expect(await mascotUrl("havai", job)).toBe(`/havai/${job}.svg`);
    expect(await mascotUrl("agy", job)).toBe(`/havai/${job}.svg`);
  }
});

test("a_failed_read_is_tried_again_and_a_good_one_is_kept", async () => {
  folders = { benim: { work: "w" } };
  failing = 1;
  const first = mascotUrl("benim", "work");
  expect(mascotUrl("benim", "work")).toBe(first); // still loading: one read for both
  await expect(first).rejects.toBe("okunamadı");
  const url = await mascotUrl("benim", "work");
  expect(url).toMatch(/^blob:/);
  expect(await mascotUrl("benim", "work")).toBe(url);
  expect(reads).toBe(2);
});
