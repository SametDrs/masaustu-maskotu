import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { fileUrl, unpack, type Picture } from "./mascot";
import type { Settings } from "./settings";

export type Hooks = "installed" | "missing" | "partial";
/** `blocker`: what in the user's Claude settings stops our hooks. `http`: some are of the old kind, which
 *  another user of the computer can answer while the app is closed. */
export type Health = { hooks: Hooks; blocker: "disabled" | null; http: boolean };
/** Whole seconds since the last event of each, null if there was none since the app started. */
export type LastEvents = { claude: number | null; agy: number | null };
/** `blocked`: the user has a status line of their own. `absent`: Antigravity, or its CLI, is not there. */
export type Agy = Hooks | "blocked" | "absent";
/** `main` serves every mood without a picture of its own. */
export type Slot = Picture | "main";
/** A mascot of the user's. `unusable`: why it cannot be shown, null if it can. */
export type Added = { id: string; name: string; unusable: string | null };
/** `own`: the name of the Claude mascot, "Benim" if it is from the user's own folder, null if there is
 *  none. `shortcut_free`: false if the shortcut is on but another program has it. `capture_refused`:
 *  Windows would not hide the windows from captures. `version`: of the app. */
export type Panel = {
  settings: Settings;
  own: string | null;
  added: Added[];
  shortcut_free: boolean;
  capture_refused: boolean;
  version: string;
};

export type Change = Partial<Omit<Settings, "home" | "lines" | "throw_record">> & { lines?: Partial<Settings["lines"]> };

/** What the page asks of the app. Everything that can fail rejects with a text for the user. */
export type Api = {
  panel(): Promise<Panel>;
  /** Of the phrases, too, whatever is left out stays. */
  change(to: Change): Promise<void>;
  resetHome(): Promise<void>;
  onSettings(listener: (settings: Settings) => void): Promise<unknown>;
  hookStatus(): Promise<Health>;
  setHooks(add: boolean): Promise<void>;
  /** Null while the window is minimized. */
  lastEvents(): Promise<LastEvents | null>;
  /** The link to Antigravity, or that of the approvals in its CLI. */
  agyStatus(approvals: boolean): Promise<Agy>;
  /** Taking the link out takes the approvals with it. */
  setAgy(approvals: boolean, add: boolean): Promise<void>;
  demo(): Promise<void>;
  /** Opens the page with the releases in the browser. */
  openReleases(): Promise<void>;
  /** The name of the picked file, or null if the dialog was cancelled. */
  pick(slot: Slot): Promise<string | null>;
  draftUrl(slot: Slot): Promise<string | null>;
  clearDraft(slot?: Slot): Promise<void>;
  add(name: string): Promise<void>;
  remove(id: string): Promise<void>;
};

export const app: Api = {
  panel: () => invoke("panel"),
  change: (to) => invoke("change_settings", { to }),
  resetHome: () => invoke("reset_home"),
  onSettings: (listener) => listen<Settings>("settings", (event) => listener(event.payload)),
  hookStatus: () => invoke("hook_status"),
  setHooks: (add) => invoke("set_hooks", { add }),
  lastEvents: () => invoke("last_events"),
  agyStatus: (approvals) => invoke("agy_status", { approvals }),
  setAgy: (approvals, add) => invoke("set_agy", { approvals, add }),
  demo: () => invoke("demo"),
  openReleases: () => invoke("open_releases"),
  pick: (slot) => invoke("pick_picture", { slot }),
  draftUrl: async (slot) => {
    const file = unpack(await invoke<ArrayBuffer>("draft_picture", { slot }));
    return file && fileUrl(file);
  },
  clearDraft: (slot) => invoke("clear_draft", { slot: slot ?? null }),
  add: (name) => invoke("add_mascot", { name }),
  remove: (id) => invoke("remove_mascot", { id }),
};
