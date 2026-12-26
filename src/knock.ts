/** The sounds of the alerts. */

/** The two notes of each, as the pitch in Hz it starts and ends at. */
const NOTES = {
  approval: [[220, 90], [220, 90]], // two short knocks on the glass
  question: [[330, 330], [440, 620]], // goes up, as one asking
  error: [[200, 140], [130, 60]], // low and falling
  finished: [[520, 520], [780, 780]], // bright and rising
} as const;

export type Kind = keyof typeof NOTES;
export const KINDS = Object.keys(NOTES) as Kind[];
/** Between the starts of two sounds played in a row, in seconds. */
const APART = 0.7;

export const kindOf = ({ mood, question }: { mood: string; question: boolean }): Kind =>
  mood === "done" ? "finished" : mood === "failed" ? "error" : question ? "question" : "approval";

/** Two short notes. `level`: from 0 to 1, and not 0. */
export function knock(
  audio: BaseAudioContext, level: number, to: AudioNode = audio.destination, kind: Kind = "approval", after = 0,
) {
  NOTES[kind].forEach(([from, down], index) => {
    const at = audio.currentTime + after + index * 0.25;
    const tone = audio.createOscillator();
    const volume = audio.createGain();
    tone.frequency.setValueAtTime(from, at);
    tone.frequency.exponentialRampToValueAtTime(down, at + 0.15);
    volume.gain.setValueAtTime(level, at);
    volume.gain.exponentialRampToValueAtTime(0.001, at + 0.15);
    tone.connect(volume).connect(to);
    tone.start(at);
    tone.stop(at + 0.15);
  });
}

/** Plays all of them for a button. A click while they still sound starts over instead of adding. */
export function sample(make: () => AudioContext = () => new AudioContext()) {
  let audio: AudioContext | undefined;
  let output: GainNode | undefined;
  return async (level: number) => {
    // Inside the click, or the browser keeps it silent.
    audio ??= make();
    await audio.resume();
    output?.disconnect();
    output = undefined;
    if (!level) return;
    output = audio.createGain();
    output.connect(audio.destination);
    KINDS.forEach((kind, index) => knock(audio!, level, output, kind, index * APART));
  };
}
