import "./card.css";
import { FRESH } from "./balloon";
import type { Screen, Spot } from "./motion";
import { bellLabel, FOOT, label, moor, Press, steady, time, unheard, type Bell, type Row, type Shown } from "./sessions";

const picture = (lines: string) => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${lines}"/></svg>`;
const BELL = "M12 3a6 6 0 0 0-6 6v4l-2 4h16l-2-4V9a6 6 0 0 0-6-6zM10 20.5h4";
const PICTURES: Record<Bell, string> = {
  all: picture(BELL),
  balloon: picture("M5 4h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-7l-5 4v-4H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z"),
  silent: picture(`${BELL}M3 3l18 18`),
};

function cell(name: string, text: string) {
  const span = document.createElement("span");
  span.className = name;
  span.textContent = text;
  return span;
}

/** The name of a session. Where it does not fit, each of its parts is cut but never its number. */
function title(name: string) {
  const [, first, ...rest] = /^([^/]*?)(\/.*?)?( · .*?)?( \d{1,3})?$/.exec(name) ?? [name, name];
  const number = rest.pop();
  const parts = [first, ...rest].filter(Boolean);
  if (parts.length + (number ? 1 : 0) < 2) return cell("project", name);
  const whole = cell("project parts", "");
  whole.append(...parts.map((part) => cell("part", part)), ...(number ? [cell("number", number)] : []));
  whole.title = name;
  return whole;
}

function button(name: string, clicked: () => void) {
  const element = document.createElement("button");
  element.type = "button";
  element.className = name;
  element.addEventListener("click", clicked);
  return element;
}

/** The list of sessions above the creature. Its element reaches down to the creature, so the pointer
 *  can go from one to the other. */
export class Card {
  readonly element = document.createElement("div");
  private list = document.createElement("div");
  private drawn = "";
  private shown: Shown[] = []; // for as long as the card is open, and so are these
  private moored: (ReturnType<typeof moor> & { on: string }) | undefined;
  private press = new Press<Row[]>((rows) => this.draw(rows));
  private guarded = false; // a click on the balloon opens it
  private since = 0; // when it opened
  private early = false; // the last press came too soon to count

  /** `rung`: the bell of a session was clicked. `late`: the card changed by itself, so its place may
   *  have to. */
  constructor(
    private picked: (session: string) => void,
    private rung: (session: string) => void,
    late: () => void,
  ) {
    this.element.id = "card";
    this.element.hidden = true;
    this.list.className = "sessions";
    this.element.append(this.list);
    document.body.append(this.element);
    this.list.addEventListener("pointerdown", (event) => {
      this.early = this.guarded && performance.now() - this.since < FRESH;
      if ((event.target as Element).closest("button")) this.press.down();
    });
    // The click comes right after these, and still needs its row.
    for (const ending of ["pointerup", "pointercancel"]) {
      addEventListener(ending, () => setTimeout(() => this.press.up() && late()));
    }
  }

  /** It opens where the balloon was: the second press of a double click there is for no row. */
  guard() {
    this.guarded = true;
  }

  show(rows: Row[]) {
    if (this.element.hidden) this.since = performance.now();
    this.element.hidden = false;
    this.press.show(rows);
  }

  /** Puts it above the creature, whose top is at `y`, and gives the rectangle it covers. The list
   *  stays where it was first put, whatever the creature does; the foot reaches down to it. */
  place(creature: Spot, screen: Screen) {
    const { element, list } = this;
    const on = JSON.stringify(screen);
    if (this.moored?.on !== on) {
      list.style.removeProperty("--room");
      this.moored = { ...moor(creature, { width: element.offsetWidth, height: list.offsetHeight }, screen), on };
      list.style.setProperty("--room", `${this.moored.room}px`);
    }
    const { x, bottom } = this.moored;
    const height = list.offsetHeight;
    const foot = Math.max(FOOT, creature.y - bottom);
    element.style.paddingBottom = `${foot}px`;
    element.style.transform = `translate(${x}px, ${bottom - height}px)`;
    return { x, y: bottom - height, width: element.offsetWidth, height: height + foot };
  }

  private draw(listed: Row[]) {
    const first = !this.shown.length;
    const rows = this.shown = steady(listed, this.shown);
    const texts = rows.map((row) => ({ ...row, running: undefined, what: label(row), seconds: time(row) }));
    // Rebuilt only for a change: a hovered row must not blink every second.
    const next = JSON.stringify(texts);
    if (next === this.drawn) return;
    this.drawn = next;
    if (!texts.length) return this.list.replaceChildren(cell("empty", "Açık oturum yok"));
    // What lies below the view stays there, as new rows come on top.
    const { list } = this;
    const below = list.scrollHeight - list.clientHeight - list.scrollTop;
    list.replaceChildren(...texts.map((row) => {
      const line = document.createElement("div");
      line.className = row.gone ? "row gone" : unheard(row) ? "row unheard" : "row";
      let session: HTMLElement;
      if (row.window) {
        session = button("session", () => this.early || this.picked(row.session));
      } else {
        session = cell("session", "");
        if (!row.gone) session.title = "Penceresi bulunamadı";
      }
      const dot = cell(`dot ${row.status}`, "");
      session.append(dot, title(row.project), cell("status", row.what), cell("time", row.seconds));
      line.append(session);
      if (row.gone) return line;
      // Beside the session and not in it, so a click is only for one of them.
      const bell = button(`bell ${row.bell}`, () => this.early || this.rung(row.session));
      bell.innerHTML = PICTURES[row.bell];
      bell.title = bellLabel(row);
      bell.ariaLabel = `${row.project}: ${bellLabel(row)}`;
      line.append(bell);
      return line;
    }));
    list.scrollTop = first ? 0 : list.scrollHeight - list.clientHeight - below;
  }

  hide() {
    this.element.hidden = true;
    this.guarded = this.early = false;
    this.press.forget();
    this.drawn = "";
    this.shown = [];
    this.moored = undefined;
    this.list.style.removeProperty("--room");
    this.list.replaceChildren();
  }
}
