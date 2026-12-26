/** What it says by itself or when it is played with, and when. It knows nothing of the page; the time
 *  is in milliseconds. */
export type Occasion = "wake" | "hit" | "shake" | "throw" | "land";

export const LINES: Record<Occasion, string[]> = {
  wake: [
    "Rüyamda bütün testler geçiyordu",
    "Hâlâ burada mısın? İyi, ben de",
    "Bir şey mi oldu? Yok mu? Uyuyorum o zaman",
    "Su içtin mi bugün?",
    "Beş dakika daha...",
    "Biraz esne istersen, ben esnedim",
    "Seni izlemiyordum, gözüm açık uyuyorum",
  ],
  hit: [
    "Ah! O neydi şimdi?",
    "Ben sana ne yaptım?",
    "Tamam tamam, uyandım!",
    "Bunu Claude'a söyleyeceğim",
  ],
  shake: [
    "Midem bulanıyor!",
    "Ben kar küresi değilim!",
    "Dünya mı dönüyor, ben mi?",
    "Sallama, kahvem dökülecek",
  ],
  throw: [
    "Uçuyoruuum!",
    "Paraşütü kontrol etmiş miydik?",
    "Bunu hiç beklemiyordum!",
    "Hoşça kal zalim dünya!",
  ],
  land: [
    "Bir daha!",
    "Yer, seni özlemişim",
    "10 üzerinden kaç?",
    "İndim, bacaklarım titriyor",
  ],
};

/** Said when the user is back after a long time and nothing has come up. Not one of the occasions
 *  above: the settings offer no lines of one's own for it. */
export const BACK = [
  "Hoş geldin! Buralar sakindi",
  "Döndün! Yerini kimseye vermedim",
  "Hoş geldin, sen yokken hiçbir şeyi bozmadım",
  "Neredeydin? Neyse, hoş geldin",
];

/** Said on waking besides the others, at night (00:00-04:59) and in the morning (06:00-09:59). */
export const TIMED = {
  night: [
    "Bu saatte hâlâ ayakta mıyız?",
    "Gece oldu, yastık seni çağırıyor",
    "Bu commit sabahı bekleyebilir",
  ],
  morning: [
    "Günaydın! Kahve hazır mı?",
    "Erkencisin, ben daha ayılamadım",
    "Güne bir esnemeyle başlayalım",
  ],
};

/** Said on landing instead of the others, after the longest throw so far. */
export const recordLine = (pixels: number) => `${pixels.toLocaleString("tr-TR")} piksel, yeni rekor!`;

const timed = (hour: number) => (hour >= 0 && hour < 5 ? TIMED.night : hour >= 6 && hour < 10 ? TIMED.morning : []);

const MOST_LINES = 20; // of the user's own for one occasion, as in settings.rs
const LONGEST_LINE = 80; // characters of each

/** The phrases in what the user typed, one to a line, and how many had to be cut. */
export function clean(text: string) {
  const all = text.split("\n").map((line) => line.replace(/\p{Cc}/gu, " ").trim()).filter(Boolean);
  let shortened = 0;
  const lines = all.slice(0, MOST_LINES).map((line) => {
    const characters = [...line];
    if (characters.length <= LONGEST_LINE) return line;
    shortened++;
    return characters.slice(0, LONGEST_LINE).join("").trimEnd();
  });
  return { lines, shortened, dropped: all.length - lines.length };
}

export class Speaker {
  private last: Partial<Record<Occasion | "back", string>> = {};

  constructor(private random = Math.random) {}

  /** Never the same one twice in a row on the same occasion. */
  line(occasion: Occasion | "back", own: string[] = [], hour?: number): string {
    const extra = occasion === "wake" && hour !== undefined ? timed(hour) : [];
    const all = new Set([...(occasion === "back" ? BACK : LINES[occasion]), ...extra, ...own]);
    all.delete(this.last[occasion] ?? "");
    const lines = [...all];
    return (this.last[occasion] = lines[Math.floor(this.random() * lines.length)]);
  }
}

const STROKE = 60; // pixels; a shorter way is no part of a shake
const TURNS = 4;
const WITHIN = 1000; // for those turns

/** Tells when the held creature is shaken from side to side. */
export class Shake {
  private low = Infinity; // how far it got to either side since the last turn
  private high = -Infinity;
  private heading = 0; // 0 until a first way is long enough
  private turns: number[] = [];
  private told = false; // this press has been one

  press() {
    this.low = Infinity;
    this.high = -Infinity;
    this.heading = 0;
    this.turns = [];
    this.told = false;
  }

  /** The hand is at `x` now. True once per press, when it has become a shake; not before it is `heard`. */
  add(x: number, now: number, heard = true): boolean {
    this.low = Math.min(this.low, x);
    this.high = Math.max(this.high, x);
    const right = this.heading <= 0 && x - this.low >= STROKE;
    const left = this.heading >= 0 && this.high - x >= STROKE;
    if (!right && !left) return false;
    const turned = this.heading !== 0;
    this.heading = right ? 1 : -1;
    this.low = this.high = x;
    if (!turned) return false;
    this.turns = [...this.turns.filter((time) => now - time <= WITHIN), now];
    if (!heard || this.told || this.turns.length < TURNS) return false;
    this.told = true;
    return true;
  }

  /** The page measures from elsewhere now: `to` says where the old places are. */
  rebase(to: (x: number) => number) {
    this.low = to(this.low);
    this.high = to(this.high);
  }
}

const MINUTE = 60_000;

/** How long it sleeps until it wakes for a moment, for a `random` from 0 to 1. */
export const wakeAfter = (random: number) => (1 + random * 2) * MINUTE;
/** And how long it is awake then. */
export const AWAKE_FOR = 4000;
