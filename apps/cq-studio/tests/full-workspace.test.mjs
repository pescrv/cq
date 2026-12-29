import test from "node:test";
import assert from "node:assert/strict";
import {
  MAX_CONCURRENT_DECODERS,
  buildPaletteItems,
  canStartConcurrently,
  decoderBadge,
  filterPaletteItems,
  formatBytes,
  formatDurationSec,
  groupDecoders,
  isValidLoraSyncWord,
  parseFrequencyInput,
  resolveFullShortcut,
} from "../src/lib/fullWorkspace.ts";

test("decoderBadge maps compatibility states accurately", () => {
  const span = { centerFreq: 145_000_000, sampleRate: 2_048_000 };

  assert.deepEqual(
    decoderBadge({ instance: "aprs", module: "aprs", enabled: true, defaultFrequency: 144_800_000 }, span),
    { kind: "on", label: "ON", tone: "ok" },
  );
  assert.deepEqual(
    decoderBadge({ instance: "aprs", module: "aprs", enabled: false, defaultFrequency: 144_800_000 }, span),
    { kind: "in-span", label: "IN SPAN", tone: "cyan" },
  );
  assert.deepEqual(
    decoderBadge({ instance: "adsb", module: "adsb", enabled: false, defaultFrequency: 1_090_000_000 }, span),
    { kind: "retune", label: "RETUNE", tone: "warn" },
  );
  assert.deepEqual(
    decoderBadge(
      { instance: "ft8", module: "ft8", enabled: false, defaultFrequency: 7_074_000, unavailable: "below min" },
      span,
    ),
    { kind: "out-of-range", label: "OOR", tone: "muted" },
  );
});

test("canStartConcurrently enforces MAX_CONCURRENT_DECODERS (4)", () => {
  assert.equal(MAX_CONCURRENT_DECODERS, 4);
  const make = (n) =>
    Array.from({ length: 5 }, (_, i) => ({
      instance: `d${i}`,
      module: `m${i}`,
      enabled: i < n,
    }));
  assert.equal(canStartConcurrently(make(0)), true);
  assert.equal(canStartConcurrently(make(3)), true);
  assert.equal(canStartConcurrently(make(4)), false);
});

test("groupDecoders groups known modules, keeps unknown, hides noaa-apt", () => {
  const groups = groupDecoders([
    { instance: "adsb", module: "adsb", enabled: false },
    { instance: "ais", module: "ais", enabled: false },
    { instance: "noaa", module: "noaa-apt", enabled: false },
    { instance: "custom", module: "custom-mod", enabled: false },
  ]);
  assert.deepEqual(
    groups.map((g) => [g.id, g.items.map((i) => i.module)]),
    [
      ["aviation", ["adsb"]],
      ["maritime-space", ["ais"]],
      ["other", ["custom-mod"]],
    ],
  );
});

test("isValidLoraSyncWord validates 0xNN and any", () => {
  assert.equal(isValidLoraSyncWord("0x12"), true);
  assert.equal(isValidLoraSyncWord("0xFF"), true);
  assert.equal(isValidLoraSyncWord("any"), true);
  assert.equal(isValidLoraSyncWord("ANY"), true);
  assert.equal(isValidLoraSyncWord("12"), false);
  assert.equal(isValidLoraSyncWord("0x123"), false);
  assert.equal(isValidLoraSyncWord("0xZZ"), false);
});

test("parseFrequencyInput handles common radio notations", () => {
  assert.equal(parseFrequencyInput("1090"), 1_090_000_000);
  assert.equal(parseFrequencyInput("145.800"), 145_800_000);
  assert.equal(parseFrequencyInput("144.8 MHz"), 144_800_000);
  assert.equal(parseFrequencyInput("7074 khz"), 7_074_000);
  assert.equal(parseFrequencyInput("162000000"), 162_000_000);
  assert.equal(parseFrequencyInput("1.09 ghz"), 1_090_000_000);
  assert.equal(parseFrequencyInput("adsb"), null);
  assert.equal(parseFrequencyInput(""), null);
  assert.equal(parseFrequencyInput("-10"), null);
});

test("filterPaletteItems prepends direct tune item for frequencies and filters text", () => {
  const items = buildPaletteItems({
    bookmarks: [{ id: "1", label: "ISS Voice", freqHz: 145_800_000, mode: "NFM" }],
    decoders: [{ instance: "adsb", module: "adsb", enabled: true, defaultFrequency: 1_090_000_000 }],
    running: true,
    muted: false,
    frozen: false,
    sigmfActive: false,
  });

  const freqMatches = filterPaletteItems(items, "145.8");
  assert.equal(freqMatches[0].category, "Tune");
  assert.equal(freqMatches[0].action.type, "tune");
  assert.equal(freqMatches[0].action.freqHz, 145_800_000);
  assert.ok(freqMatches.some((m) => m.category === "Bookmarks" && m.label === "ISS Voice"));

  const decMatches = filterPaletteItems(items, "adsb");
  assert.ok(decMatches.some((m) => m.category === "Decoders"));

  assert.equal(filterPaletteItems(items, "").length, items.length);
});

test("resolveFullShortcut maps Ctrl/Cmd+K, Alt+1..4, 1..7 and action keys", () => {
  assert.deepEqual(resolveFullShortcut({ key: "k", ctrlKey: true }), { type: "palette" });
  assert.deepEqual(resolveFullShortcut({ key: "K", metaKey: true }), { type: "palette" });
  // Palette toggles even inside an input.
  assert.deepEqual(
    resolveFullShortcut({ key: "k", ctrlKey: true, target: { tagName: "INPUT" } }),
    { type: "palette" },
  );
  // Blocked when a modal is open.
  assert.equal(resolveFullShortcut({ key: "k", ctrlKey: true }, { modalOpen: true }), null);

  assert.deepEqual(resolveFullShortcut({ key: "1", altKey: true }), { type: "workspace", tab: "radio" });
  assert.deepEqual(resolveFullShortcut({ key: "2", altKey: true }), { type: "workspace", tab: "decoders" });
  assert.deepEqual(resolveFullShortcut({ key: "3", altKey: true }), { type: "workspace", tab: "map" });
  assert.deepEqual(resolveFullShortcut({ key: "4", altKey: true }), { type: "workspace", tab: "history" });

  assert.deepEqual(resolveFullShortcut({ key: "1" }), { type: "mode", mode: "NFM" });
  assert.deepEqual(resolveFullShortcut({ key: "7" }), { type: "mode", mode: "CW" });
  assert.deepEqual(resolveFullShortcut({ key: "b" }), { type: "bookmark" });
  assert.deepEqual(resolveFullShortcut({ key: "Z" }), { type: "freeze" });
  assert.deepEqual(resolveFullShortcut({ key: "a" }), { type: "auto_db" });
  assert.deepEqual(resolveFullShortcut({ key: "r" }), { type: "sigmf_toggle" });
  assert.deepEqual(resolveFullShortcut({ key: "f" }), { type: "focus_freq" });
  assert.deepEqual(resolveFullShortcut({ key: " " }), { type: "toggle_source" });

  // Ignored in editable targets and while palette is open.
  assert.equal(resolveFullShortcut({ key: "b", target: { tagName: "INPUT" } }), null);
  assert.equal(resolveFullShortcut({ key: "1", target: { tagName: "TEXTAREA" } }), null);
  assert.equal(resolveFullShortcut({ key: "a", target: { isContentEditable: true } }), null);
  assert.equal(resolveFullShortcut({ key: "z" }, { paletteOpen: true }), null);

  // Shift+Arrow seek is NOT claimed by resolveFullShortcut.
  assert.equal(resolveFullShortcut({ key: "ArrowLeft", shiftKey: true }), null);
  assert.equal(resolveFullShortcut({ key: "ArrowRight", shiftKey: true }), null);
});

test("formatBytes and formatDurationSec produce compact readouts", () => {
  assert.equal(formatBytes(512), "512 B");
  assert.equal(formatBytes(2048), "2.0 KB");
  assert.equal(formatBytes(5 * 1024 * 1024), "5.0 MB");
  assert.equal(formatDurationSec(45), "45s");
  assert.equal(formatDurationSec(125), "2m 05s");
  assert.equal(formatDurationSec(3720), "1h 02m");
});
