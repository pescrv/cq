import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  DB_RANGE_MAX_LIMIT,
  DB_RANGE_MIN_LIMIT,
  DEFAULT_WATERFALL_COLORMAP,
  DEFAULT_WATERFALL_PREFS,
  DEFAULT_WATERFALL_RANGE_PRESET,
  WATERFALL_COLORMAPS,
  WATERFALL_PREFS_STORAGE_KEY,
  WATERFALL_RANGE_PRESETS,
  buildColormapLut,
  getWaterfallLut,
  getWaterfallRangePreset,
  isValidColormapId,
  isValidRangePresetId,
  loadWaterfallPrefs,
  saveWaterfallPrefs,
  validateDbRange,
} from "../src/lib/waterfallPresets.ts";

function createMemoryStorage(initial = {}) {
  const store = new Map(Object.entries(initial));
  return {
    getItem(key) {
      return store.has(key) ? store.get(key) : null;
    },
    setItem(key, value) {
      store.set(key, String(value));
    },
    removeItem(key) {
      store.delete(key);
    },
    _store: store,
  };
}

describe("waterfall colormap LUTs", () => {
  it("exposes curated colormaps with turbo as default", () => {
    assert.equal(DEFAULT_WATERFALL_COLORMAP, "turbo");
    const ids = WATERFALL_COLORMAPS.map((c) => c.id);
    assert.deepEqual(ids, ["turbo", "inferno", "viridis", "classic", "grayscale"]);
    for (const id of ids) {
      assert.equal(isValidColormapId(id), true);
    }
    assert.equal(isValidColormapId("plasma"), false);
    assert.equal(isValidColormapId(null), false);
    assert.equal(isValidColormapId(42), false);
  });

  it("builds deterministic 256-entry RGB LUTs (768 bytes) for every colormap", () => {
    const luts = new Map();
    for (const { id } of WATERFALL_COLORMAPS) {
      const a = buildColormapLut(id);
      const b = buildColormapLut(id);
      assert.ok(a instanceof Uint8Array);
      assert.equal(a.length, 256 * 3);
      assert.deepEqual(a, b, `LUT for ${id} must be deterministic`);
      for (let i = 0; i < a.length; i += 1) {
        assert.ok(Number.isInteger(a[i]) && a[i] >= 0 && a[i] <= 255);
      }
      luts.set(id, a);
    }

    // All four colormaps must be distinct
    const ids = WATERFALL_COLORMAPS.map((c) => c.id);
    for (let i = 0; i < ids.length; i += 1) {
      for (let j = i + 1; j < ids.length; j += 1) {
        assert.notDeepEqual(
          luts.get(ids[i]),
          luts.get(ids[j]),
          `${ids[i]} and ${ids[j]} LUTs should differ`,
        );
      }
    }
  });

  it("produces monotonic R=G=B ramp for grayscale from 0 to 255", () => {
    const lut = buildColormapLut("grayscale");
    assert.equal(lut[0], 0);
    assert.equal(lut[1], 0);
    assert.equal(lut[2], 0);
    assert.equal(lut[255 * 3], 255);
    assert.equal(lut[255 * 3 + 1], 255);
    assert.equal(lut[255 * 3 + 2], 255);
    for (let i = 0; i < 256; i += 1) {
      const base = i * 3;
      assert.equal(lut[base], lut[base + 1]);
      assert.equal(lut[base + 1], lut[base + 2]);
      if (i > 0) {
        assert.ok(lut[base] >= lut[(i - 1) * 3]);
      }
    }
  });

  it("caches LUTs via getWaterfallLut and falls back to turbo for unknown id", () => {
    const turbo1 = getWaterfallLut("turbo");
    const turbo2 = getWaterfallLut("turbo");
    assert.equal(turbo1, turbo2);
    const fallback = getWaterfallLut("unknown");
    assert.deepEqual(fallback, turbo1);
  });
});

describe("waterfall dynamic-range presets & validateDbRange", () => {
  it("defines expected curated range presets and default", () => {
    assert.equal(DEFAULT_WATERFALL_RANGE_PRESET, "standard");
    assert.deepEqual(
      WATERFALL_RANGE_PRESETS.map((p) => [p.id, p.minDb, p.maxDb]),
      [
        ["wide", -120, -20],
        ["standard", -110, -10],
        ["strong", -90, 0],
        ["weak", -130, -50],
      ],
    );
    for (const preset of WATERFALL_RANGE_PRESETS) {
      assert.equal(isValidRangePresetId(preset.id), true);
      assert.deepEqual(validateDbRange(preset.minDb, preset.maxDb), {
        minDb: preset.minDb,
        maxDb: preset.maxDb,
      });
    }
    assert.equal(isValidRangePresetId("ultra"), false);
    assert.equal(isValidRangePresetId(undefined), false);
    assert.equal(getWaterfallRangePreset("weak").minDb, -130);
    assert.equal(getWaterfallRangePreset("invalid").id, DEFAULT_WATERFALL_RANGE_PRESET);
  });

  it("validates dB ranges and rejects degenerate, reversed, non-finite, or out-of-bounds values", () => {
    assert.deepEqual(validateDbRange(-120, -20), { minDb: -120, maxDb: -20 });
    assert.deepEqual(validateDbRange(-100, -99), { minDb: -100, maxDb: -99 });
    assert.deepEqual(validateDbRange(DB_RANGE_MIN_LIMIT, DB_RANGE_MAX_LIMIT), {
      minDb: DB_RANGE_MIN_LIMIT,
      maxDb: DB_RANGE_MAX_LIMIT,
    });

    assert.equal(validateDbRange(-50, -50), null);
    assert.equal(validateDbRange(-20, -120), null);
    assert.equal(validateDbRange(-50, -49.5), null);
    assert.equal(validateDbRange(Number.NaN, -10), null);
    assert.equal(validateDbRange(-110, Number.POSITIVE_INFINITY), null);
    assert.equal(validateDbRange(Number.NEGATIVE_INFINITY, -10), null);
    assert.equal(validateDbRange(DB_RANGE_MIN_LIMIT - 1, -10), null);
    assert.equal(validateDbRange(-110, DB_RANGE_MAX_LIMIT + 1), null);
  });
});

describe("waterfall preferences persistence (safe localStorage)", () => {
  it("round-trips valid preferences using storage adapter", () => {
    const storage = createMemoryStorage();
    const prefs = { colormap: "viridis", rangePreset: "weak", smoothing: "off" };
    assert.equal(saveWaterfallPrefs(prefs, storage), true);
    assert.deepEqual(loadWaterfallPrefs(storage), prefs);
    assert.equal(
      storage.getItem(WATERFALL_PREFS_STORAGE_KEY),
      JSON.stringify(prefs),
    );
  });

  it("falls back to defaults on missing, malformed, or partially invalid JSON", () => {
    const empty = createMemoryStorage();
    assert.deepEqual(loadWaterfallPrefs(empty), DEFAULT_WATERFALL_PREFS);

    const badJson = createMemoryStorage({ [WATERFALL_PREFS_STORAGE_KEY]: "{not-json" });
    assert.deepEqual(loadWaterfallPrefs(badJson), DEFAULT_WATERFALL_PREFS);

    const nonObject = createMemoryStorage({ [WATERFALL_PREFS_STORAGE_KEY]: "[]" });
    assert.deepEqual(loadWaterfallPrefs(nonObject), DEFAULT_WATERFALL_PREFS);

    const partial = createMemoryStorage({
      [WATERFALL_PREFS_STORAGE_KEY]: JSON.stringify({
        colormap: "classic",
        rangePreset: "bogus",
      }),
    });
    assert.deepEqual(loadWaterfallPrefs(partial), {
      colormap: "classic",
      rangePreset: DEFAULT_WATERFALL_RANGE_PRESET,
      smoothing: "off",
    });
  });

  it("sanitizes invalid fields on save and supports custom keys", () => {
    const storage = createMemoryStorage();
    const ok = saveWaterfallPrefs(
      { colormap: "nope", rangePreset: "strong" },
      storage,
      "custom.wf.key",
    );
    assert.equal(ok, true);
    assert.deepEqual(loadWaterfallPrefs(storage, "custom.wf.key"), {
      colormap: DEFAULT_WATERFALL_COLORMAP,
      rangePreset: "strong",
      smoothing: "off",
    });
  });

  it("guards against null or throwing storage (private mode / restricted webview)", () => {
    assert.deepEqual(loadWaterfallPrefs(null), DEFAULT_WATERFALL_PREFS);
    assert.equal(saveWaterfallPrefs(DEFAULT_WATERFALL_PREFS, null), false);

    const throwing = {
      getItem() {
        throw new Error("SecurityError");
      },
      setItem() {
        throw new Error("QuotaExceededError");
      },
    };
    assert.deepEqual(loadWaterfallPrefs(throwing), DEFAULT_WATERFALL_PREFS);
    assert.equal(saveWaterfallPrefs(DEFAULT_WATERFALL_PREFS, throwing), false);
  });
});
