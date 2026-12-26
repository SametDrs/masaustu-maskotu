import "./menu.css";
import { sameAlert, type Alert } from "./balloon";
import { away, type Screen, type Spot, type Stage } from "./motion";
import { FOOT, moor } from "./sessions";

export type Act = "snooze" | "settings" | "mute5" | "mute30" | "hide" | "unmute" | "quit";
/** `gone`: it has nothing to do any more, and only keeps its place. */
export type Item = { act: Act; label: string; gone?: true };
/** `alert`: the one on screen that can be put off. */
export type State = { alert: Alert | undefined; muted: boolean };

/** The rows from top to bottom. `first`: the first alert there was since the menu opened, and whether it
 *  opened during a mute. The menu stands on its last row, so only the top one may go or come: that is
 *  for the first alert alone, never for another in its place. */
export function items({ alert, muted }: State, first: State): Item[] {
  const all: (Item | false)[] = [
    !!first.alert && sameAlert(alert, first.alert) && { act: "snooze", label: "3 dk sonra hatırlat" },
    { act: "settings", label: "Ayarlar" },
    { act: "mute5", label: "5 dakika sustur" },
    { act: "mute30", label: "30 dakika sustur" },
    { act: "hide", label: "Ben açana kadar gizle" },
    first.muted && { act: "unmute", label: "Susturmayı bitir", ...(!muted && { gone: true as const }) },
    { act: "quit", label: "Çık" },
  ];
  return all.filter((item) => item !== false);
}

/** Whether a menu that opened with the alert `cause` on screen may stay. The creature stands still under
 *  it, also when that alert goes on; but another one that calls the creature away closes it. */
export const bearsMenu = (visible: boolean, view: { stage: Stage; cause: number }, cause: number) =>
  visible && (!away(view.stage) || view.cause === cause);

/** Tells a click of the right button from one with the left button down as well, or before. */
export class RightClick {
  private alone = false;

  /** Any button goes down. `held`: the creature is in the hand; `buttons`: all that are down now. */
  down(button: number, buttons: number, held: boolean) {
    this.alone = button === 2 && buttons === 2 && !held;
  }

  /** The right one is up. */
  up(held: boolean): boolean {
    const { alone } = this;
    this.alone = false;
    return alone && !held;
  }
}

/** What a right click on the creature opens. Its element reaches down to the creature, as that of the
 *  card does. */
export class Menu {
  readonly element = document.createElement("div");
  private list = document.createElement("div");
  private first: State | undefined; // while it is open
  private drawn = "";
  private moored: { x: number; bottom: number } | undefined;
  private held = false; // a button of the mouse is down on it

  /** `chosen`: for `snooze` with its alert. `late`: a press is over that kept it from changing. */
  constructor(private chosen: (act: Act, alert: Alert | undefined) => void, late: () => void) {
    this.element.id = "menu";
    this.element.hidden = true;
    this.list.className = "items";
    this.list.role = "menu";
    this.list.ariaLabel = "Maskot menüsü";
    this.element.append(this.list);
    document.body.append(this.element);
    this.list.addEventListener("pointerdown", () => (this.held = true));
    // The click comes right after these, and still needs its row.
    for (const ending of ["pointerup", "pointercancel"]) {
      addEventListener(ending, () => setTimeout(() => {
        if (!this.held) return;
        this.held = false;
        late();
      }));
    }
  }

  get open(): boolean {
    return this.first !== undefined;
  }

  /** Opens it, or tells the open one what has changed. During a press nothing does. */
  show(state: State) {
    if (this.held) return;
    this.first = { alert: this.first?.alert ?? state.alert, muted: this.first?.muted ?? state.muted };
    this.element.hidden = false;
    const rows = items(state, this.first);
    // Rebuilt only for a change: a hovered row must not blink.
    const next = JSON.stringify(rows);
    if (next === this.drawn) return;
    this.drawn = next;
    this.list.replaceChildren(...rows.map(({ act, label, gone }) => {
      const row = document.createElement("button");
      row.type = "button";
      row.role = "menuitem";
      row.textContent = label;
      row.disabled = !!gone;
      row.addEventListener("click", () => this.chosen(act, act === "snooze" ? this.first?.alert : undefined));
      return row;
    }));
  }

  /** Puts it above the creature, whose top is at `y`, and gives the rectangle it covers. It stands where
   *  it was first put, whatever the creature does; the foot reaches down to it. */
  place(creature: Spot, screen: Screen) {
    const { element, list } = this;
    this.moored ??= moor(creature, { width: element.offsetWidth, height: list.offsetHeight }, screen);
    const { x, bottom } = this.moored;
    const height = list.offsetHeight;
    const foot = Math.max(FOOT, creature.y - bottom);
    element.style.paddingBottom = `${foot}px`;
    element.style.transform = `translate(${x}px, ${bottom - height}px)`;
    return { x, y: bottom - height, width: element.offsetWidth, height: height + foot };
  }

  hide() {
    this.element.hidden = true;
    this.first = this.moored = undefined;
    this.held = false;
    this.drawn = "";
    this.list.replaceChildren();
  }
}
