import { isTauri } from "@tauri-apps/api/core";
import { agyRows } from "./agy-rows";
import { app, type Agy, type Api, type LastEvents, type Panel, type Slot } from "./ayarlar-api";
import { HOOKS, HookLink } from "./hook-link";
import { Drafts, type Mark } from "./drafts";
import { sample } from "./knock";
import { lastEvent } from "./last-event";
import { latest } from "./latest";
import { clean, type Occasion } from "./lines";
import { mascotUrl, Persistent, standIn, type Mascot } from "./mascot";
import { apart, type Patience, type Settings } from "./settings";
import { loudness } from "./surroundings";
import { unusableNotes } from "./unusable";

const element = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const mascots = element("mascots");
const sound = element<HTMLInputElement>("sound");
const volume = element<HTMLInputElement>("volume");
const pause = element<HTMLInputElement>("pause");
const linger = element<HTMLInputElement>("linger");
const shortcut = element<HTMLInputElement>("shortcut");
const hideFromCapture = element<HTMLInputElement>("hide-from-capture");
const update = element<HTMLInputElement>("update");
const reset = element<HTMLButtonElement>("reset");
const range = element<HTMLInputElement>("range");
const ends = {
  start: element<HTMLInputElement>("range-start"),
  end: element<HTMLInputElement>("range-end"),
};
const hook = element<HTMLButtonElement>("hook");
const agyHook = element<HTMLButtonElement>("agy-hook");
const agyRemove = element<HTMLButtonElement>("agy-remove");
const agyApprovals = element<HTMLInputElement>("agy-approvals");
const addDialog = element<HTMLDialogElement>("add");
const removeDialog = element<HTMLDialogElement>("remove");
const nameField = element<HTMLInputElement>("name");
const save = element<HTMLButtonElement>("save");
const patience = [...document.querySelectorAll<HTMLInputElement>("[name=patience]")];
const helpers = [...document.querySelectorAll<HTMLInputElement>("[name=helpers]")];

let api: Api = app;
let panel: Panel;

/** Runs something the user asked for and shows its error, if any. */
async function attempt(what: () => Promise<unknown>, place = "error") {
  element(place).textContent = "";
  try {
    await what();
  } catch (error) {
    element(place).textContent = String(error);
  }
}

function make<K extends keyof HTMLElementTagNameMap>(tag: K, className = "", text = "") {
  const made = document.createElement(tag);
  made.className = className;
  made.textContent = text;
  return made;
}

function picture(url?: string) {
  const image = make("img");
  image.alt = "";
  image.draggable = false;
  if (url) image.src = url;
  return image;
}

/** The mascot at work; a built-in one while its own picture cannot be read. */
function portrait(id: Mascot) {
  const image = picture();
  const show = (url: string | undefined) => {
    if (url) image.src = url;
  };
  void new Persistent().get(() => mascotUrl(id, "work"), () => show(standIn(undefined, id, "work"))).then(show);
  return image;
}

function cross(label: string, click: () => void) {
  const button = make("button", "cross", "×");
  button.type = "button";
  button.setAttribute("aria-label", label);
  button.title = label;
  button.addEventListener("click", click);
  return button;
}

/* Maskot */

/** `unusable`: why it cannot be chosen, if it cannot. */
function tile(id: Mascot, name: string, removable: boolean, unusable: string | null = null) {
  const box = make("div", "mascot");
  const label = make("label");
  const input = make("input");
  input.type = "radio";
  input.name = "mascot";
  input.value = id;
  input.disabled = unusable !== null;
  input.addEventListener("change", () => void attempt(() => api.change({ mascot: id })).then(refresh));
  const face = make("span", "tile");
  const text = make("span", "", name);
  text.title = unusable ?? name;
  // Its own picture is the very thing that is not shown, and another one would mislead.
  face.append(unusable === null ? portrait(id) : make("span", "plus", "!"), text);
  label.append(input, face);
  box.append(label);
  if (removable) box.append(cross(`${name} maskotunu kaldır`, () => askRemove(id, name)));
  return box;
}

function drawMascots() {
  // Drawn anew only when the list changes, so the keyboard stays where it is.
  const list: [Mascot, string][] = [["pitir", "Pıtır"], ["havai", "Havai"]];
  if (panel.own) list.unshift(["benim", panel.own]);
  const key = JSON.stringify([list, panel.added]);
  if (mascots.dataset.key === key) return;
  mascots.dataset.key = key;
  const add = make("button", "tile");
  add.type = "button";
  const plus = make("span", "plus", "+");
  plus.setAttribute("aria-hidden", "true");
  add.append(plus, make("span", "", "Ekle"));
  add.setAttribute("aria-label", "Maskot ekle");
  add.addEventListener("click", openAdd);
  mascots.replaceChildren(
    ...list.map(([id, name]) => tile(id, name, false)),
    ...panel.added.map(({ id, name, unusable }) => tile(id, name, true, unusable)),
    add,
    ...unusableNotes(panel.added).map((note) => make("p", "hint", note)),
  );
}

function askRemove(id: string, name: string) {
  element("remove-title").textContent = `${name} kaldırılsın mı?`;
  removeDialog.returnValue = "";
  removeDialog.onclose = () => {
    if (removeDialog.returnValue === "yes") void attempt(() => api.remove(id)).then(refresh);
  };
  removeDialog.showModal();
}

/* Maskot ekle */

const SLOTS: [Slot, string][] = [
  ["sleep", "Uyku"], ["work", "Çalışma"], ["wait", "Bekleme"], ["done", "Bitiş"], ["angry", "Kızgın"], ["sulk", "Küs"],
];
const picked = new Map<Slot, string>();
let picking = false;

function slot(id: Slot, name: string) {
  const box = make("div", "mascot");
  const url = picked.get(id);
  const button = make("button", "tile");
  button.type = "button";
  button.id = `slot-${id}`;
  button.disabled = picking;
  button.setAttribute("aria-label", `${name}: ${url ? "görseli değiştir" : "görsel seç"}`);
  const plus = make("span", "plus", "+");
  button.append(url ? picture(url) : plus, make("span", "", name));
  button.addEventListener("click", () => void pick(id));
  box.append(button);
  if (url) {
    box.append(cross(`${name} görselini çıkar`, () => {
      void attempt(() => api.clearDraft(id), "add-error");
      forget(id);
      drawSlots(id);
    }));
  }
  return box;
}

function forget(id: Slot) {
  URL.revokeObjectURL(picked.get(id) ?? "");
  picked.delete(id);
}

function drawSlots(focus?: Slot) {
  element("main-slot").replaceChildren(slot("main", "Görsel"));
  element("slots").replaceChildren(...SLOTS.map(([id, name]) => slot(id, name)));
  save.disabled = picking || picked.size === 0;
  if (focus) element(`slot-${focus}`).focus();
}

async function pick(id: Slot) {
  if (picking) return;
  picking = true;
  drawSlots();
  await attempt(async () => {
    const name = await api.pick(id);
    if (name === null) return;
    const url = await api.draftUrl(id);
    const image = new Image();
    image.src = url ?? "";
    try {
      await image.decode();
    } catch {
      forget(id);
      await api.clearDraft(id);
      throw "Görsel açılamadı, dosya bozuk olabilir.";
    }
    forget(id);
    picked.set(id, url!);
    nameField.value ||= name.slice(0, 40);
  }, "add-error");
  picking = false;
  drawSlots(id);
}

function openAdd() {
  void api.clearDraft();
  picked.clear();
  picking = false;
  nameField.value = "";
  element("add-error").textContent = "";
  addDialog.querySelector("details")!.open = false;
  drawSlots();
  addDialog.showModal();
}

/* Son olay */

/** How often the last events are asked for, in milliseconds. */
const LAST_EVERY = 5000;
/** Whose last event is of interest: linked, and not known to be blocked or in error. */
const linked = { claude: false, agy: false };
let last: LastEvents | null = null;

/** In elements of their own, which are not read out at every change. */
function drawLast() {
  element("hooks-last").textContent = last && linked.claude ? lastEvent(last.claude) : "";
  element("agy-hooks-last").textContent = last && linked.agy ? lastEvent(last.agy) : "";
}

const askLast = latest(() => api.lastEvents(), (next) => {
  // Nobody sees the window now.
  if (next === null) return;
  last = next;
  drawLast();
});

/** Never rejects. */
async function showLast() {
  drawLast();
  if (document.hidden || !(linked.claude || linked.agy)) return;
  await askLast().catch(console.error);
}

/* Claude bağlantısı */

const claude = new HookLink(
  { hookStatus: () => api.hookStatus(), setHooks: (add) => api.setHooks(add) },
  ({ text, error, action, last }) => {
    element("hooks").textContent = text;
    element("hooks").classList.toggle("error", error);
    if (action) hook.textContent = action;
    hook.disabled = claude.busy;
    linked.claude = last;
    void showLast();
  },
);

/* Antigravity bağlantısı */

const AGY_HOOKS: Record<Agy, string> = {
  installed: "Deneysel. Kurulu",
  missing: "Deneysel. Kurulu değil",
  partial: "Deneysel. Eksik ya da eski",
  blocked: "",
  absent: "", // its row is hidden
};
const AGY_APPROVALS: Record<Agy, string> = {
  installed: "Deneysel. Masaüstü uygulamasındaki onaylar algılanamaz",
  missing: "Deneysel. Masaüstü uygulamasındaki onaylar algılanamaz",
  partial: "Deneysel. Eksik ya da eski, yenilemek için kapatıp aç",
  blocked: "Kendi durum satırın var, ona dokunulmadığı için açılamaz",
  absent: "", // its row is hidden
};
let agy: { hooks?: Agy; approvals?: Agy } = {};
let agyTurn: Promise<void> = Promise.resolve();
/** Why the last change failed; stays until the next one. */
let agyFailed = { hooks: "", approvals: "" };

/** Makes the change, if any, and shows how things are now. One at a time, so what is shown is the
 *  newest. Never rejects. */
function showAgy(change?: { approvals: boolean; add: boolean }) {
  agyHook.disabled = agyRemove.disabled = agyApprovals.disabled = true;
  agyTurn = agyTurn.then(async () => {
    if (change) agyFailed = { hooks: "", approvals: "" };
    const errors = { hooks: "", approvals: "" };
    for (const part of ["hooks", "approvals"] as const) {
      const approvals = part === "approvals";
      try {
        if (change?.approvals === approvals) await api.setAgy(approvals, change.add);
      } catch (error) {
        agyFailed[part] = String(error);
      }
      try {
        agy[part] = await api.agyStatus(approvals);
      } catch (error) {
        agy[part] = undefined;
        errors[part] = String(error);
      }
    }
    drawAgy({ hooks: agyFailed.hooks || errors.hooks, approvals: agyFailed.approvals || errors.approvals });
  });
}

function drawAgy(errors: { hooks: string; approvals: string }) {
  const say = (id: string, error: string, text: string) => {
    element(id).textContent = error || text;
    element(id).classList.toggle("error", error !== "");
  };
  const rows = agyRows(agy);
  element("agy-hooks-row").hidden = !rows.hooks;
  element("agy-approvals-row").hidden = !rows.approvals;
  say("agy-hooks", errors.hooks, AGY_HOOKS[agy.hooks ?? "missing"]);
  // Unknown, as with a file that cannot be read: taking out is the only safe thing to offer.
  const shown = agy.hooks === undefined ? "installed" : agy.hooks === "partial" ? "partial"
    : agy.hooks === "installed" ? "installed" : "missing";
  agyHook.textContent = HOOKS[shown][1];
  agyHook.disabled = agy.hooks === "absent";
  agyRemove.hidden = agy.hooks !== "partial";
  agyRemove.disabled = false;
  const there = agy.approvals === "installed" || agy.approvals === "partial";
  // Of no use without the link, but what is there can be taken out.
  const early = agy.approvals === "missing" && agy.hooks !== "installed";
  say("agy-approvals-hint", errors.approvals, early ? "Önce Antigravity bağlantısını kur" : AGY_APPROVALS[agy.approvals ?? "missing"]);
  // On whenever ours is there, so that switching takes it out.
  agyApprovals.checked = there;
  agyApprovals.disabled = !there && (early || agy.approvals !== "missing");
  linked.agy = errors.hooks === "" && (agy.hooks === "installed" || agy.hooks === "partial");
  void showLast();
}

/* Replikler */

const areas = [...document.querySelectorAll<HTMLTextAreaElement>("[data-occasion]")];
const occasion = (area: HTMLTextAreaElement) => area.dataset.occasion as Occasion;
/** After the last key, in milliseconds. Short, as closing the window need not let the page save. */
const TYPED = 150;
let typing: number | undefined;

/** What is not kept stays in the field, and is said. */
function sayCut(area: HTMLTextAreaElement) {
  const { shortened, dropped } = clean(area.value);
  element(`${area.id}-cut`).textContent = [
    shortened ? `80 karakteri geçen ${shortened} satır kısaltılarak kaydedildi.` : "",
    dropped ? `En çok 20 replik: sondaki ${dropped} satır kaydedilmedi.` : "",
  ].filter(Boolean).join(" ");
}

/** Each save carries only what was edited: the other lists stay as they are. */
const drafts = new Drafts<Occasion>((edited) => {
  const lines = areas.filter((area) => edited.includes(occasion(area)))
    .map((area) => [occasion(area), clean(area.value).lines]);
  return api.change({ lines: Object.fromEntries(lines) });
});

function showLines(saved: Settings["lines"], mark: Mark<Occasion>) {
  for (const area of areas) {
    const lines = saved[occasion(area)];
    // Not under the user's hands, nor over a newer edit, nor over what already says the same.
    if (area !== document.activeElement && drafts.takes(occasion(area), mark)
      && clean(area.value).lines.join("\n") !== lines.join("\n")) {
      area.value = lines.join("\n");
    }
    // Typing before the saved phrases are there would replace them.
    area.disabled = false;
    sayCut(area);
  }
}

function saveLines() {
  clearTimeout(typing);
  const saving = drafts.save();
  if (saving) void attempt(() => saving).then(refresh);
}

/* Ayarlar */

const sliderRange = () => ({ start: Number(ends.start.value), end: Number(ends.end.value) });

function showRange({ start, end }: { start: number; end: number }) {
  for (const [name, value] of [["start", start], ["end", end]] as const) {
    ends[name].value = String(value);
    ends[name].setAttribute("aria-valuetext", `%${value}`);
    element(`range-${name}-value`).textContent = `%${value}`;
  }
}

function render(mark: Mark<Occasion>) {
  const { settings } = panel;
  drawMascots();
  for (const input of mascots.querySelectorAll("input")) input.checked = input.value === settings.mascot;
  sound.checked = settings.sound;
  volume.value = String(settings.volume);
  volume.disabled = !settings.sound;
  pause.checked = settings.pause;
  linger.checked = settings.linger;
  shortcut.checked = settings.shortcut;
  hideFromCapture.checked = settings.hide_from_capture;
  update.checked = settings.update;
  element("shortcut-hint").textContent = settings.shortcut && !panel.shortcut_free
    ? "Ctrl+Alt+Y başka bir programda, çalışmıyor"
    : "Ctrl+Alt+Y uyarıya götürür, sonra geri";
  element("capture-hint").textContent = panel.capture_refused
    ? "Windows izin vermedi, maskot kayıtta görünür"
    : "Maskot ve bu pencere yalnızca senin ekranında görünür";
  for (const input of patience) input.checked = input.value === settings.patience;
  for (const input of helpers) input.checked = Number(input.value) === settings.helpers;
  reset.disabled = settings.home === null;
  range.checked = settings.range !== null;
  element("sliders").hidden = !range.checked;
  showRange(settings.range ?? { start: 0, end: 100 });
  showLines(settings.lines, mark);
  element("version").textContent = `Sürüm ${panel.version}`;
}

const askPanel = latest(async () => ({ mark: drafts.mark(), next: await api.panel() }), ({ mark, next }) => {
  panel = next;
  render(mark);
});

/** Shows how things are now. Only the app knows that, and whether it got the shortcut's keys. Never
 *  rejects. */
const refresh = () => askPanel().catch((error) => {
  element("error").textContent = String(error);
});

function connect() {
  const change = (input: HTMLInputElement, to: () => Partial<Omit<Settings, "home">>) =>
    input.addEventListener("change", () => void attempt(() => api.change(to())).then(refresh));
  change(sound, () => ({ sound: sound.checked }));
  change(volume, () => ({ volume: Number(volume.value) }));
  change(pause, () => ({ pause: pause.checked }));
  change(linger, () => ({ linger: linger.checked }));
  change(shortcut, () => ({ shortcut: shortcut.checked }));
  change(hideFromCapture, () => ({ hide_from_capture: hideFromCapture.checked }));
  change(update, () => ({ update: update.checked }));
  for (const input of patience) change(input, () => ({ patience: input.value as Patience }));
  for (const input of helpers) change(input, () => ({ helpers: Number(input.value) }));
  change(range, () => ({ range: range.checked ? { start: 0, end: 100 } : null }));
  for (const moved of ["start", "end"] as const) {
    ends[moved].addEventListener("input", () => showRange(apart(sliderRange(), moved)));
    change(ends[moved], () => ({ range: sliderRange() }));
  }
  for (const area of areas) {
    // Also while typing: closing the window need not leave the field first.
    area.addEventListener("input", () => {
      sayCut(area);
      drafts.edit(occasion(area));
      clearTimeout(typing);
      typing = window.setTimeout(saveLines, TYPED);
    });
    area.addEventListener("change", saveLines);
  }
  // What still waits goes out now, as far as a closing window lets it.
  addEventListener("pagehide", saveLines);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) saveLines();
  });
  reset.addEventListener("click", () => void attempt(api.resetHome));
  element("demo").addEventListener("click", () => void attempt(api.demo));
  element("releases").addEventListener("click", () => void attempt(api.openReleases));
  const listen = sample();
  // Also with the sound off: it is asked for.
  element("listen").addEventListener("click", () => void attempt(() => listen(loudness(true, Number(volume.value)))));
  hook.addEventListener("click", () => {
    hook.disabled = true;
    void claude.press();
  });
  // Another program may have changed them meanwhile.
  addEventListener("focus", () => {
    void claude.refresh();
    showAgy();
  });
  setInterval(() => void showLast(), LAST_EVERY);
  document.addEventListener("visibilitychange", () => void showLast());
  agyHook.addEventListener("click", () =>
    showAgy({ approvals: false, add: agy.hooks === "missing" || agy.hooks === "partial" }));
  agyRemove.addEventListener("click", () => showAgy({ approvals: false, add: false }));
  agyApprovals.addEventListener("change", () => showAgy({ approvals: true, add: agyApprovals.checked }));

  element("cancel").addEventListener("click", () => addDialog.close());
  addDialog.addEventListener("close", () => {
    void api.clearDraft();
    for (const id of [...picked.keys()]) forget(id);
  });
  element("form").addEventListener("submit", (event) => {
    event.preventDefault();
    if (save.disabled) return;
    save.disabled = true;
    void attempt(async () => {
      await api.add(nameField.value);
      addDialog.close();
    }, "add-error").then(refresh).finally(() => (save.disabled = picked.size === 0));
  });
}

// The browser's own menu only serves to paste.
addEventListener("contextmenu", (event) => {
  if (!(event.target as Element).closest("textarea, [type=text]")) event.preventDefault();
});

async function start() {
  if (import.meta.env.DEV && !isTauri()) api = (await import("./ayarlar-mock")).mock();
  connect();
  await api.onSettings(() => void refresh());
  await refresh();
  showAgy();
  await claude.refresh();
}

void start().catch((error) => (element("error").textContent = String(error)));
