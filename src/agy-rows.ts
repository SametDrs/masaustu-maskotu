import type { Agy } from "./ayarlar-api";

/** Which Antigravity rows the settings window shows: not those of what is not on this computer. An
 *  unknown status stays, as its row says why. */
export const agyRows = ({ hooks, approvals }: { hooks?: Agy; approvals?: Agy }) =>
  ({ hooks: hooks !== "absent", approvals: approvals !== "absent" });
