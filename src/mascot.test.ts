import { afterEach, expect, test, vi } from "vitest";
import { customFile, floats, Persistent, pictureFor, RETRY, standIn, unpack, working, type Picture } from "./mascot";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/** A mascot folder as the app reads it: a missing picture is answered with `work`. */
const folder = (...names: Picture[]) => async (picture: Picture) => {
  const name = [picture, "work" as const].find((n) => names.includes(n));
  return name ? { mime: "image/svg+xml", bytes: [...name].map((c) => c.charCodeAt(0)) } : null;
};
const read = async (picture: Picture, ...names: Picture[]) => {
  const file = await customFile(picture, folder(...names));
  return file && String.fromCharCode(...file.bytes);
};

test("own_angry_and_sulk_pictures_are_used", async () => {
  expect(await read("angry", "work", "wait", "angry")).toBe("angry");
  expect(await read("sulk", "wait", "sulk")).toBe("sulk");
});

test("missing_angry_or_sulk_falls_back_to_wait", async () => {
  for (const picture of ["angry", "sulk"] as const) {
    expect(await read(picture, "work", "wait")).toBe("wait");
    expect(await read(picture, "wait")).toBe("wait");
    expect(await read(picture, "work")).toBe("work");
    expect(await read(picture)).toBe(null);
  }
  expect(await read("done", "work", "wait")).toBe("work");
});

test("own_mascot_is_never_asked_for_failed", async () => {
  const asked: Picture[] = [];
  const spy = (picture: Picture) => (asked.push(picture), folder("work", "wait", "failed")(picture));
  const file = await customFile("failed", spy);
  expect(file && String.fromCharCode(...file.bytes)).toBe("wait");
  expect(asked).toEqual(["wait"]);
  expect(await read("failed", "work")).toBe("work");
  expect(await read("failed")).toBe(null);
});

test("a_failed_picture_is_asked_for_again_but_only_now_and_then", async () => {
  vi.useFakeTimers();
  vi.spyOn(console, "error").mockImplementation(() => {});
  const pictures = new Persistent();
  const [load, failed, got] = [vi.fn(async () => "url"), vi.fn(), vi.fn()];
  load.mockRejectedValueOnce("okunamadı").mockRejectedValueOnce("okunamadı");
  void pictures.get(load, failed).then(got);
  await vi.advanceTimersByTimeAsync(RETRY - 1);
  expect([load.mock.calls.length, failed.mock.calls.length]).toEqual([1, 1]);
  await vi.advanceTimersByTimeAsync(1);
  expect([load.mock.calls.length, failed.mock.calls.length, got.mock.calls.length]).toEqual([2, 2, 0]);
  await vi.advanceTimersByTimeAsync(RETRY);
  expect(got.mock.calls).toEqual([["url"]]);
  await vi.advanceTimersByTimeAsync(10 * RETRY);
  expect(load).toHaveBeenCalledTimes(3);
});

test("a_picture_nobody_wants_any_more_is_not_asked_for_again", async () => {
  vi.useFakeTimers();
  vi.spyOn(console, "error").mockImplementation(() => {});
  const pictures = new Persistent();
  const [broken, failed] = [vi.fn(() => Promise.reject("okunamadı")), vi.fn()];
  const first = pictures.get(broken, failed);
  const second = pictures.get(async () => "url", failed);
  expect(await second).toBe("url");
  await vi.advanceTimersByTimeAsync(10 * RETRY);
  expect(await first).toBeUndefined();
  expect([broken.mock.calls.length, failed.mock.calls.length]).toEqual([1, 0]);
});

test("while_a_picture_fails_the_one_before_stays_or_a_built_in_one_comes", () => {
  expect(standIn("benim", "benim", "wait")).toBeUndefined();
  expect(standIn(undefined, "benim", "wait")).toBe("/pitir/wait.svg");
  expect(standIn("benim", "agy", "wait")).toBe("/havai/wait.svg"); // never the face of another
});

test("picture_follows_the_stage", () => {
  for (const mood of ["wait", "done", "failed"] as const) {
    expect((["calm", "bubble", "center"] as const).map((s) => pictureFor(mood, s))).toEqual([mood, mood, mood]);
    expect((["impatient", "flushed", "pause", "sulk"] as const).map((s) => pictureFor(mood, s)))
      .toEqual(["wait", "wait", "angry", "sulk"]);
  }
});

test("the_job_shows_only_at_work", () => {
  for (const job of ["read", "edit", "run", "web"] as const) {
    expect(pictureFor("work", "calm", job)).toBe(job);
    for (const mood of ["sleep", "wait", "done", "failed"] as const) {
      expect((["calm", "bubble", "center"] as const).map((s) => pictureFor(mood, s, job))).toEqual([mood, mood, mood]);
      expect(pictureFor(mood, "pause", job)).toBe("angry");
    }
  }
  expect(pictureFor("work", "calm", null)).toBe("work");
  expect(["work", "read", "edit", "run", "web", "wait", "sleep", ""].map(working))
    .toEqual([true, true, true, true, true, false, false, false]);
});

test("single_added_picture_serves_every_mood", async () => {
  // The app stores a single picture as `work`.
  for (const picture of ["sleep", "work", "wait", "done", "failed", "angry", "sulk", "read", "edit", "run", "web"] as const) {
    expect(await read(picture, "work")).toBe("work");
  }
});

test("packed_picture_is_a_type_and_the_file", () => {
  const packed = (...bytes: number[]) => new Uint8Array(bytes).buffer;
  expect(unpack(packed())).toBe(null);
  expect(unpack(packed(9, 1))).toBe(null);
  expect(unpack(packed(1, 7, 8))).toEqual({ mime: "image/png", bytes: new Uint8Array([7, 8]) });
  expect(unpack(packed(0))?.mime).toBe("image/svg+xml");
  expect(unpack(packed(2))?.mime).toBe("image/webp");
});

test("only_havai_and_agy_float", () => {
  expect((["benim", "agy", "pitir", "havai", "m-0123456789abcdef"] as const).map(floats))
    .toEqual([false, true, false, true, false]);
});
