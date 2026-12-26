import type { Added } from "./ayarlar-api";

/** What is said below the mascots of those that cannot be shown. */
export const unusableNotes = (added: Added[]): string[] =>
  added.flatMap(({ name, unusable }) => (unusable ? [`${name} kullanılamıyor. ${unusable}`] : []));
