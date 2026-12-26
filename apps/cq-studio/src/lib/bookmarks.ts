import type { DemodMode } from "../bridge/types";

export const BOOKMARKS_STORAGE_KEY = "cq-studio.bookmarks.v1";
export const MAX_FREQ_HZ = 6_000_000_000;
export const MAX_BOOKMARK_LABEL_LEN = 64;

export const SUPPORTED_DEMOD_MODES: readonly DemodMode[] = [
  "NFM",
  "WFM",
  "AM",
  "SAM",
  "USB",
  "LSB",
  "CW",
];

export interface BookmarkEntry {
  id: string;
  label: string;
  freqHz: number;
  mode: DemodMode;
  category?: string;
  notes?: string;
  builtin?: boolean;
}

export interface BookmarkInput {
  id?: string;
  label: string;
  freqHz: number;
  mode: DemodMode;
  category?: string;
  notes?: string;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

/**
 * Curated offline-first ITU Region 1 (Spain / ES) bandplan quick-jump presets.
 */
export const DEFAULT_BOOKMARKS: readonly BookmarkEntry[] = [
  {
    id: "preset-fm-99-9",
    label: "FM Broadcast",
    freqHz: 99_900_000,
    mode: "WFM",
    category: "Broadcast",
    notes: "87.5–108.0 MHz WFM",
    builtin: true,
  },
  {
    id: "preset-air-118-0",
    label: "Airband Low",
    freqHz: 118_000_000,
    mode: "AM",
    category: "Air",
    notes: "118.0–137.0 MHz ITU R1 (ES) Airband",
    builtin: true,
  },
  {
    id: "preset-air-121-5",
    label: "Airband Guard",
    freqHz: 121_500_000,
    mode: "AM",
    category: "Air",
    notes: "118.0–137.0 MHz VHF Emergency",
    builtin: true,
  },
  {
    id: "preset-noaa-137-1",
    label: "NOAA APT",
    freqHz: 137_100_000,
    mode: "NFM",
    category: "Sat",
    notes: "NOAA-19 APT downlink",
    builtin: true,
  },
  {
    id: "preset-meteor-137-9",
    label: "Meteor-M2 LRPT",
    freqHz: 137_900_000,
    mode: "NFM",
    category: "Sat",
    notes: "Meteor-M2-3/4 LRPT downlink",
    builtin: true,
  },
  {
    id: "preset-2m-aprs",
    label: "2m APRS (EU)",
    freqHz: 144_800_000,
    mode: "NFM",
    category: "VHF",
    notes: "ITU R1 1200 Bd AFSK APRS",
    builtin: true,
  },
  {
    id: "preset-2m-calling",
    label: "2m FM Calling",
    freqHz: 145_500_000,
    mode: "NFM",
    category: "VHF",
    notes: "ITU R1 2m simplex calling",
    builtin: true,
  },
  {
    id: "preset-adsb-1090",
    label: "ADS-B 1090ES",
    freqHz: 1_090_000_000,
    mode: "AM",
    category: "Air",
    notes: "Mode-S / ADS-B transponder",
    builtin: true,
  },
  {
    id: "preset-40m-ft8",
    label: "40m FT8",
    freqHz: 7_074_000,
    mode: "USB",
    category: "HF",
    notes: "7.074 MHz USB weak-signal",
    builtin: true,
  },
  {
    id: "preset-20m-ft8",
    label: "20m FT8",
    freqHz: 14_074_000,
    mode: "USB",
    category: "HF",
    notes: "14.074 MHz USB weak-signal",
    builtin: true,
  },
];

export function isValidDemodMode(raw: unknown): raw is DemodMode {
  return (
    typeof raw === "string" &&
    (SUPPORTED_DEMOD_MODES as readonly string[]).includes(raw.toUpperCase())
  );
}

/**
 * Parse a user frequency entry as Hz.
 * Values `>= 10_000` are interpreted as Hz; smaller positive values as MHz.
 */
export function parseFreqInputHz(raw: string | number): number | null {
  const num = typeof raw === "number" ? raw : Number(raw.trim());
  if (!Number.isFinite(num) || num <= 0) return null;
  const freqHz = Math.round(num >= 10_000 ? num : num * 1_000_000);
  if (freqHz <= 0 || freqHz > MAX_FREQ_HZ) return null;
  return freqHz;
}

/**
 * Format a frequency in Hz into a compact MHz string for preset/bookmark chips.
 */
export function formatFreqShortMhz(freqHz: number): string {
  if (!Number.isFinite(freqHz) || freqHz < 0) return "—";
  const mhz = freqHz / 1_000_000;
  if (mhz >= 1000) return mhz.toFixed(1);
  if (mhz >= 100 && freqHz % 100_000 === 0) return mhz.toFixed(1);
  if (freqHz % 1_000 === 0) return mhz.toFixed(3);
  return mhz.toFixed(6).replace(/0+$/, "").replace(/\.$/, "");
}

/**
 * Canonical deduplication key combining integer Hz and uppercase mode.
 */
export function bookmarkKey(entry: Pick<BookmarkEntry, "freqHz" | "mode">): string {
  return `${Math.round(entry.freqHz)}:${entry.mode.toUpperCase()}`;
}

/**
 * Validate and normalize a bookmark candidate. Returns `null` if invalid.
 */
export function validateBookmark(raw: unknown): BookmarkEntry | null {
  if (typeof raw !== "object" || raw === null) return null;
  const obj = raw as Record<string, unknown>;

  if (typeof obj.label !== "string") return null;
  const label = obj.label.trim().slice(0, MAX_BOOKMARK_LABEL_LEN);
  if (!label) return null;

  const freqHz =
    typeof obj.freqHz === "number" && Number.isFinite(obj.freqHz)
      ? Math.round(obj.freqHz)
      : null;
  if (freqHz === null || freqHz <= 0 || freqHz > MAX_FREQ_HZ) return null;

  if (typeof obj.mode !== "string") return null;
  const upperMode = obj.mode.trim().toUpperCase();
  if (!isValidDemodMode(upperMode)) return null;

  const rawId = typeof obj.id === "string" ? obj.id.trim() : "";
  const id = rawId || `user-${freqHz}-${upperMode.toLowerCase()}`;

  const entry: BookmarkEntry = {
    id,
    label,
    freqHz,
    mode: upperMode as DemodMode,
  };
  if (typeof obj.category === "string" && obj.category.trim()) {
    entry.category = obj.category.trim().slice(0, 24);
  }
  if (typeof obj.notes === "string" && obj.notes.trim()) {
    entry.notes = obj.notes.trim().slice(0, 120);
  }
  if (obj.builtin === true) {
    entry.builtin = true;
  }
  return entry;
}

/**
 * Remove duplicate bookmarks by `(freqHz, mode)` key, preserving first occurrence.
 */
export function dedupeBookmarks(entries: readonly BookmarkEntry[]): BookmarkEntry[] {
  const seen = new Set<string>();
  const result: BookmarkEntry[] = [];
  for (const entry of entries) {
    const key = bookmarkKey(entry);
    if (seen.has(key)) continue;
    seen.add(key);
    result.push(entry);
  }
  return result;
}

/**
 * Add a validated bookmark to `list`, rejecting invalid entries or duplicates.
 */
export function addBookmark(
  list: readonly BookmarkEntry[],
  input: BookmarkInput,
): { bookmarks: BookmarkEntry[]; added: BookmarkEntry | null; error: string | null } {
  const validated = validateBookmark(input);
  if (!validated) {
    return {
      bookmarks: [...list],
      added: null,
      error: "Invalid bookmark: provide a label, frequency (0–6 GHz), and mode.",
    };
  }
  const key = bookmarkKey(validated);
  if (list.some((item) => bookmarkKey(item) === key)) {
    return {
      bookmarks: [...list],
      added: null,
      error: `Bookmark already exists for ${formatFreqShortMhz(validated.freqHz)} MHz ${validated.mode}.`,
    };
  }
  return {
    bookmarks: [...list, validated],
    added: validated,
    error: null,
  };
}

/**
 * Remove a bookmark by id.
 */
export function removeBookmark(
  list: readonly BookmarkEntry[],
  id: string,
): BookmarkEntry[] {
  return list.filter((entry) => entry.id !== id);
}

/**
 * Serialize user bookmarks to JSON string.
 */
export function serializeBookmarks(entries: readonly BookmarkEntry[]): string {
  const clean = dedupeBookmarks(entries.filter((e) => !e.builtin));
  return JSON.stringify(clean);
}

/**
 * Parse, validate, and deduplicate bookmarks from a JSON string.
 * Returns an empty array for malformed or non-array payloads.
 */
export function deserializeBookmarks(raw: string | null): BookmarkEntry[] {
  if (!raw) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) return [];
  const valid: BookmarkEntry[] = [];
  for (const item of parsed) {
    const entry = validateBookmark(item);
    if (entry && !entry.builtin) {
      valid.push(entry);
    }
  }
  return dedupeBookmarks(valid);
}

function getDefaultStorage(): StorageLike | null {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
  } catch {
    return null;
  }
  return null;
}

/**
 * Load user bookmarks safely from `localStorage` (guarded against restricted webviews).
 */
export function loadBookmarks(
  storage?: StorageLike | null,
  key: string = BOOKMARKS_STORAGE_KEY,
): BookmarkEntry[] {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return [];
  try {
    return deserializeBookmarks(target.getItem(key));
  } catch {
    return [];
  }
}

/**
 * Persist user bookmarks safely to `localStorage`. Returns `false` if storage is unavailable or throws.
 */
export function saveBookmarks(
  entries: readonly BookmarkEntry[],
  storage?: StorageLike | null,
  key: string = BOOKMARKS_STORAGE_KEY,
): boolean {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return false;
  try {
    target.setItem(key, serializeBookmarks(entries));
    return true;
  } catch {
    return false;
  }
}
