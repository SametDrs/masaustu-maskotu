/** What the balloon says, what a click on it does, and which alert its button puts off. */
import { type Screen, type Spot, type Stage } from "./motion";

/** The session of the demo, as in app.rs. */
export const DEMO = "yaratik:dene";
export const FRESH = 400; // ms in which a balloon about something else takes no click
export const GAP = 12; // pixels between the balloon and the creature
const EDGE = 8; // pixels between the balloon and the edge of the work area

type View = { stage: Stage; text: string; session: string | null; cause: number };
/** One alert of one session. A later one of the same session has another cause. */
export type Alert = { session: string; cause: number };
/** Without a `click` it lets clicks through. `later`: the alert that the button puts off. */
export type Said = { text: string; click?: "card" | "settings" | Alert; later?: Alert };

export const sameAlert = (a: Alert | undefined, b: Alert | undefined) =>
  a?.session === b?.session && a?.cause === b?.cause;

/** The alert on screen, the demo's too. */
const alertOf = ({ stage, session, cause }: View): Alert | undefined =>
  stage === "calm" || session === null ? undefined : { session, cause };

/** The alert on screen that can be put off. */
export function putOff(view: View): Alert | undefined {
  const alert = alertOf(view);
  return alert?.session === DEMO ? undefined : alert;
}

/** What comes first of all there is to say. The summary is about several sessions, so nothing in it can
 *  be put off. */
export function saying(view: View, { summary = "", hint = "", phrase = "" }): Said {
  if (summary) return { text: summary, click: "card" };
  if (view.text) return { text: view.text, click: alertOf(view), later: putOff(view) };
  if (hint) return { text: hint, click: "settings" };
  return { text: phrase };
}

/** Where the balloon goes above a creature whose top is at `y`, inside the work area. */
export function above({ x, y }: Spot, { width, height }: { width: number; height: number }, screen: Screen): Spot {
  return {
    x: Math.min(Math.max(x - width / 2, screen.left + EDGE), screen.right - width - EDGE),
    y: Math.max(y - GAP - height, screen.top + EDGE),
  };
}

export class Balloon {
  private words = document.createElement("span");
  private button = document.createElement("button");
  private drawn: Said = { text: "" };
  private since = 0; // when it began to be about that
  // Until the click, if any: whether the press began on the button, and whether it ended there.
  private pressed: { said: Said; button: boolean; up?: boolean } | undefined;
  private held = false; // the button of the mouse is down on it
  private at: Spot = { x: 0, y: 0 };

  /** `late`: a press is over that kept it from changing. */
  constructor(
    private element: HTMLElement,
    private clicked: (on: NonNullable<Said["click"]>) => void,
    private snoozed: (alert: Alert) => void,
    private late: () => void,
  ) {
    this.button.type = "button";
    this.button.textContent = "3 dk sonra";
    this.button.ariaLabel = "3 dk sonra hatırlat";
    element.append(this.words, this.button);
    this.button.hidden = element.hidden = true;
    element.addEventListener("pointerdown", (event) => {
      this.pressed = undefined;
      if (event.button !== 0 || performance.now() - this.since < FRESH) return;
      this.pressed = { said: this.drawn, button: this.onButton(event) };
      this.held = true;
    });
    // The click itself does not tell: it goes to what holds both ends of the press.
    element.addEventListener("pointerup", (event) => {
      if (this.pressed) this.pressed.up = this.onButton(event);
    });
    element.addEventListener("click", () => this.click());
    // The click comes right after these.
    for (const ending of ["pointerup", "pointercancel"]) addEventListener(ending, () => setTimeout(() => this.release()));
  }

  /** Says that above the creature, whose top is at `y`, and gives the rectangle that takes clicks, if
   *  any. Without anything to say it is gone at once. During a press it stays as and where it is, so a
   *  click meets what was pressed. */
  show(said: Said | undefined, creature: Spot, screen: Screen) {
    const { element } = this;
    if (!said || (!said.text && !this.held)) {
      this.drawn = { text: "" };
      this.pressed = undefined;
      this.held = false;
      element.hidden = true;
      return null;
    }
    if (!this.held) this.draw(said);
    const { offsetWidth: width, offsetHeight: height } = element;
    if (!this.held) this.at = above(creature, { width, height }, screen);
    element.style.transform = `translate(${this.at.x}px, ${this.at.y}px)`;
    return this.drawn.click ? { ...this.at, width, height } : null;
  }

  /** The press is over, or the window will not hear of its end. */
  release() {
    if (!this.held) return;
    this.held = false;
    this.late();
  }

  private draw(said: Said) {
    const { element, words, button, drawn } = this;
    if (!about(said, drawn)) this.since = performance.now();
    this.drawn = said;
    if (words.textContent !== said.text) words.textContent = said.text;
    button.hidden = !said.later;
    element.classList.toggle("useful", !!said.click);
    element.hidden = false;
  }

  private onButton = (event: Event) => event.target === this.button;

  private click() {
    const { pressed } = this;
    this.pressed = undefined;
    // Pressed on one part and let go on the other is no click.
    if (!pressed || pressed.button !== pressed.up) return;
    const { click, later } = pressed.said;
    if (pressed.button) {
      if (later) this.snoozed(later);
    } else if (click) {
      this.clicked(click);
    }
  }
}

/** Whether both are about the same: only the words may differ. */
function about(a: Said, b: Said): boolean {
  if (!a.text !== !b.text) return false;
  if (typeof a.click === "object" && typeof b.click === "object") return sameAlert(a.click, b.click);
  return a.click === b.click;
}
