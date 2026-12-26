import { expect, test } from "vitest";
import { agyRows } from "./agy-rows";

test("only_the_absent_row_is_hidden", () => {
  expect(agyRows({ hooks: "absent", approvals: "absent" })).toEqual({ hooks: false, approvals: false });
  expect(agyRows({ hooks: "missing", approvals: "absent" })).toEqual({ hooks: true, approvals: false });
  expect(agyRows({ hooks: "absent", approvals: "missing" })).toEqual({ hooks: false, approvals: true });
});

test("every_other_status_is_shown_also_an_unknown_one", () => {
  for (const status of ["installed", "missing", "partial", "blocked", undefined] as const) {
    expect(agyRows({ hooks: status, approvals: status })).toEqual({ hooks: true, approvals: true });
  }
});
