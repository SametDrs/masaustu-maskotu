import "./card.css";
import { ago, bellLabel, label, Press, steady, unheard, type Bell, type Row } from "./sessions";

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
  private order: string[] = []; // of the sessions, for as long as the card is open
  private press = new Press<Row[]>((rows) => this.draw(rows));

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
      if ((event.target as Element).closest("button")) this.press.down();
    });
    // The click comes right after these, and still needs its row.
    for (const ending of ["pointerup", "pointercancel"]) {
      addEventListener(ending, () => setTimeout(() => this.press.up() && late()));
    }
  }

  show(rows: Row[]) {
    this.element.hidden = false;
    this.press.show(rows);
  }

  private draw(listed: Row[]) {
    const rows = steady(listed, this.order);
    this.order = rows.map((row) => row.session);
    const texts = rows.map((row) => ({ ...row, seconds: row.seconds === null ? "" : ago(row.seconds) }));
    // Rebuilt only for a change: a hovered row must not blink every second.
    const next = JSON.stringify(texts);
    if (next === this.drawn) return;
    this.drawn = next;
    if (!texts.length) return this.list.replaceChildren(cell("empty", "Açık oturum yok"));
    const { scrollTop } = this.list;
    this.list.replaceChildren(...texts.map((row) => {
      const line = document.createElement("div");
      line.className = unheard(row) ? "row unheard" : "row";
      let session: HTMLElement;
      if (row.window) {
        session = button("session", () => this.picked(row.session));
      } else {
        session = cell("session", "");
        session.title = "Penceresi bulunamadı";
      }
      const dot = cell(`dot ${row.status}`, "");
      session.append(dot, cell("project", row.project), cell("status", label(row)), cell("time", row.seconds));
      // Beside the session and not in it, so a click is only for one of them.
      const bell = button(`bell ${row.bell}`, () => this.rung(row.session));
      bell.innerHTML = PICTURES[row.bell];
      bell.title = bellLabel(row);
      bell.ariaLabel = `${row.project}: ${bellLabel(row)}`;
      line.append(session, bell);
      return line;
    }));
    this.list.scrollTop = scrollTop;
  }

  hide() {
    this.element.hidden = true;
    this.press.forget();
    this.drawn = "";
    this.order = [];
    this.list.replaceChildren();
  }
}
