import {
  DEFAULT_SPECTRUM_SMOOTHING,
  isValidSmoothingPresetId,
  type SpectrumSmoothingPresetId,
} from "./spectrumSmoothing";

export type WaterfallColormapId = "turbo" | "inferno" | "viridis" | "classic" | "grayscale";
export type WaterfallRangePresetId = "wide" | "standard" | "strong" | "weak";

export interface WaterfallColormapMeta {
  id: WaterfallColormapId;
  label: string;
}

export interface DbRange {
  minDb: number;
  maxDb: number;
}

export interface WaterfallRangePreset extends DbRange {
  id: WaterfallRangePresetId;
  label: string;
}

export interface WaterfallPreferences {
  colormap: WaterfallColormapId;
  rangePreset: WaterfallRangePresetId;
  smoothing?: SpectrumSmoothingPresetId;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

export const WATERFALL_PREFS_STORAGE_KEY = "cq-studio.waterfallPrefs.v1";

export const DEFAULT_WATERFALL_COLORMAP: WaterfallColormapId = "turbo";
export const DEFAULT_WATERFALL_RANGE_PRESET: WaterfallRangePresetId = "standard";

export const DEFAULT_WATERFALL_PREFS: WaterfallPreferences = {
  colormap: DEFAULT_WATERFALL_COLORMAP,
  rangePreset: DEFAULT_WATERFALL_RANGE_PRESET,
  smoothing: DEFAULT_SPECTRUM_SMOOTHING,
};

export const WATERFALL_COLORMAPS: readonly WaterfallColormapMeta[] = [
  { id: "turbo", label: "Turbo" },
  { id: "inferno", label: "Inferno" },
  { id: "viridis", label: "Viridis" },
  { id: "classic", label: "Classic" },
  { id: "grayscale", label: "Grayscale" },
];

export const WATERFALL_RANGE_PRESETS: readonly WaterfallRangePreset[] = [
  { id: "wide", label: "Wide", minDb: -120, maxDb: -20 },
  { id: "standard", label: "Standard", minDb: -110, maxDb: -10 },
  { id: "strong", label: "Strong", minDb: -90, maxDb: 0 },
  { id: "weak", label: "Weak", minDb: -130, maxDb: -50 },
];

export const DB_RANGE_MIN_LIMIT = -200;
export const DB_RANGE_MAX_LIMIT = 60;
export const DB_RANGE_MIN_SPAN = 1;

type RgbStop = readonly [number, number, number, number];

const COLORMAP_STOPS: Record<WaterfallColormapId, readonly RgbStop[]> = {
  turbo: [
    [0.0, 48, 18, 59],
    [0.15, 65, 69, 171],
    [0.3, 40, 150, 232],
    [0.45, 36, 209, 168],
    [0.6, 164, 252, 60],
    [0.75, 249, 192, 42],
    [0.9, 224, 65, 19],
    [1.0, 122, 4, 3],
  ],
  inferno: [
    [0.0, 8, 9, 16],
    [0.25, 46, 16, 88],
    [0.52, 164, 42, 88],
    [0.78, 236, 138, 38],
    [0.94, 252, 220, 96],
    [1.0, 255, 252, 235],
  ],
  viridis: [
    [0.0, 68, 1, 84],
    [0.2, 65, 68, 135],
    [0.4, 42, 120, 142],
    [0.6, 34, 168, 132],
    [0.8, 122, 209, 81],
    [1.0, 253, 231, 37],
  ],
  classic: [
    [0.0, 6, 10, 18],
    [0.2, 12, 34, 62],
    [0.42, 16, 86, 108],
    [0.64, 34, 178, 170],
    [0.82, 234, 179, 8],
    [0.94, 249, 115, 22],
    [1.0, 255, 251, 235],
  ],
  grayscale: [
    [0.0, 0, 0, 0],
    [1.0, 255, 255, 255],
  ],
};

function interpolateStops(stops: readonly RgbStop[]): Uint8Array {
  const lut = new Uint8Array(256 * 3);
  for (let i = 0; i < 256; i += 1) {
    const t = i / 255;
    let a = stops[0];
    let b = stops[stops.length - 1];
    for (let s = 0; s < stops.length - 1; s += 1) {
      if (t >= stops[s][0] && t <= stops[s + 1][0]) {
        a = stops[s];
        b = stops[s + 1];
        break;
      }
    }
    const span = Math.max(1e-6, b[0] - a[0]);
    const k = (t - a[0]) / span;
    const base = i * 3;
    lut[base] = Math.min(255, Math.max(0, Math.round(a[1] + (b[1] - a[1]) * k)));
    lut[base + 1] = Math.min(255, Math.max(0, Math.round(a[2] + (b[2] - a[2]) * k)));
    lut[base + 2] = Math.min(255, Math.max(0, Math.round(a[3] + (b[3] - a[3]) * k)));
  }
  return lut;
}

export function isValidColormapId(raw: unknown): raw is WaterfallColormapId {
  return (
    typeof raw === "string" &&
    (raw === "turbo" || raw === "inferno" || raw === "viridis" || raw === "classic" || raw === "grayscale")
  );
}

export function isValidRangePresetId(raw: unknown): raw is WaterfallRangePresetId {
  return (
    typeof raw === "string" &&
    (raw === "wide" || raw === "standard" || raw === "strong" || raw === "weak")
  );
}

/**
 * Build a deterministic 256-entry RGB lookup table (768 bytes) for a curated colormap.
 * Falls back to `turbo` if given an unrecognized identifier at runtime.
 */
export function buildColormapLut(id: WaterfallColormapId): Uint8Array {
  const safeId = isValidColormapId(id) ? id : DEFAULT_WATERFALL_COLORMAP;
  return interpolateStops(COLORMAP_STOPS[safeId]);
}

const LUT_CACHE: Partial<Record<WaterfallColormapId, Uint8Array>> = {};

/**
 * Return a cached 256-entry RGB lookup table for the given colormap id.
 */
export function getWaterfallLut(id: WaterfallColormapId): Uint8Array {
  const safeId = isValidColormapId(id) ? id : DEFAULT_WATERFALL_COLORMAP;
  let lut = LUT_CACHE[safeId];
  if (!lut) {
    lut = buildColormapLut(safeId);
    LUT_CACHE[safeId] = lut;
  }
  return lut;
}

/**
 * Resolve a dynamic-range preset by id, falling back to `standard` if unknown.
 */
export function getWaterfallRangePreset(id: WaterfallRangePresetId): WaterfallRangePreset {
  const found = WATERFALL_RANGE_PRESETS.find((preset) => preset.id === id);
  if (found) return found;
  return (
    WATERFALL_RANGE_PRESETS.find((preset) => preset.id === DEFAULT_WATERFALL_RANGE_PRESET) ??
    WATERFALL_RANGE_PRESETS[0]
  );
}

/**
 * Validate a `[minDb, maxDb]` dynamic range.
 * Returns normalized `{ minDb, maxDb }` or `null` when invalid.
 */
export function validateDbRange(minDb: number, maxDb: number): DbRange | null {
  if (!Number.isFinite(minDb) || !Number.isFinite(maxDb)) return null;
  if (minDb < DB_RANGE_MIN_LIMIT || maxDb > DB_RANGE_MAX_LIMIT) return null;
  if (maxDb - minDb < DB_RANGE_MIN_SPAN) return null;
  return { minDb, maxDb };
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
 * Load waterfall preferences safely from `localStorage`.
 * Guarded against restricted webviews, private browsing, or malformed JSON.
 */
export function loadWaterfallPrefs(
  storage?: StorageLike | null,
  key: string = WATERFALL_PREFS_STORAGE_KEY,
): WaterfallPreferences {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return { ...DEFAULT_WATERFALL_PREFS };
  try {
    const raw = target.getItem(key);
    if (!raw) return { ...DEFAULT_WATERFALL_PREFS };
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) {
      return { ...DEFAULT_WATERFALL_PREFS };
    }
    const obj = parsed as Record<string, unknown>;
    return {
      colormap: isValidColormapId(obj.colormap)
        ? obj.colormap
        : DEFAULT_WATERFALL_COLORMAP,
      rangePreset: isValidRangePresetId(obj.rangePreset)
        ? obj.rangePreset
        : DEFAULT_WATERFALL_RANGE_PRESET,
      smoothing: isValidSmoothingPresetId(obj.smoothing)
        ? obj.smoothing
        : DEFAULT_SPECTRUM_SMOOTHING,
    };
  } catch {
    return { ...DEFAULT_WATERFALL_PREFS };
  }
}

/**
 * Persist waterfall preferences safely to `localStorage`.
 * Returns `false` if storage is unavailable or throws.
 */
export function saveWaterfallPrefs(
  prefs: WaterfallPreferences,
  storage?: StorageLike | null,
  key: string = WATERFALL_PREFS_STORAGE_KEY,
): boolean {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return false;
  try {
    const sanitized: WaterfallPreferences = {
      colormap: isValidColormapId(prefs.colormap)
        ? prefs.colormap
        : DEFAULT_WATERFALL_COLORMAP,
      rangePreset: isValidRangePresetId(prefs.rangePreset)
        ? prefs.rangePreset
        : DEFAULT_WATERFALL_RANGE_PRESET,
      smoothing: isValidSmoothingPresetId(prefs.smoothing)
        ? prefs.smoothing
        : DEFAULT_SPECTRUM_SMOOTHING,
    };
    target.setItem(key, JSON.stringify(sanitized));
    return true;
  } catch {
    return false;
  }
}
