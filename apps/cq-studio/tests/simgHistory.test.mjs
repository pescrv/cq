import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  DEFAULT_SIMG_HISTORY_MAX_BYTES,
  DEFAULT_SIMG_HISTORY_MAX_ITEMS,
  SIMG_HISTORY_METADATA_OVERHEAD_BYTES,
  clearSimgHistory,
  estimateSimgBytes,
  formatSimgBytes,
  normalizeSimgDecoder,
  pushSimgCapture,
  removeSimgCapture,
  totalSimgHistoryBytes,
  validateSimgCaptureMeta,
} from "../src/lib/simgHistory.ts";

function makeCapture(overrides = {}) {
  return {
    id: "cap-1",
    seq: 1,
    width: 100,
    height: 50,
    channels: 3,
    rowsReceived: 50,
    timestampMs: Date.UTC(2026, 11, 26, 8, 0, 0),
    decoder: "meteor-lrpt",
    isFinal: true,
    ...overrides,
  };
}

describe("normalizeSimgDecoder", () => {
  it("lowercases and trims decoder names", () => {
    assert.equal(normalizeSimgDecoder("  NOAA-APT "), "noaa-apt");
    assert.equal(normalizeSimgDecoder("Meteor-LRPT"), "meteor-lrpt");
  });

  it("falls back to unknown for empty or non-string values", () => {
    assert.equal(normalizeSimgDecoder(""), "unknown");
    assert.equal(normalizeSimgDecoder("   "), "unknown");
    assert.equal(normalizeSimgDecoder(null), "unknown");
    assert.equal(normalizeSimgDecoder(undefined), "unknown");
  });

  it("truncates overly long decoder labels", () => {
    const long = "a".repeat(120);
    assert.equal(normalizeSimgDecoder(long).length, 64);
  });
});

describe("validateSimgCaptureMeta", () => {
  it("accepts valid 1ch, 3ch, and 4ch metadata", () => {
    for (const channels of [1, 3, 4]) {
      const res = validateSimgCaptureMeta(makeCapture({ channels }));
      assert.equal(res.valid, true);
      if (res.valid) {
        assert.equal(res.channels, channels);
        assert.equal(res.decoder, "meteor-lrpt");
      }
    }
  });

  it("rejects invalid width, height, channels, rowsReceived, and timestampMs", () => {
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ width: 0 })), {
      valid: false,
      reason: "invalid_width",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ width: 20000 })), {
      valid: false,
      reason: "invalid_width",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ width: 12.5 })), {
      valid: false,
      reason: "invalid_width",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ height: -1 })), {
      valid: false,
      reason: "invalid_height",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ channels: 2 })), {
      valid: false,
      reason: "invalid_channels",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ rowsReceived: -1 })), {
      valid: false,
      reason: "invalid_rows_received",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ rowsReceived: 51 })), {
      valid: false,
      reason: "invalid_rows_received",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ timestampMs: Number.NaN })), {
      valid: false,
      reason: "invalid_timestamp",
    });
    assert.deepEqual(validateSimgCaptureMeta(makeCapture({ timestampMs: -10 })), {
      valid: false,
      reason: "invalid_timestamp",
    });
  });
});

describe("estimateSimgBytes & formatSimgBytes", () => {
  it("estimates RGBA bytes plus optional dataUrl length and overhead", () => {
    const base = estimateSimgBytes({ width: 10, height: 20 });
    assert.equal(base, 10 * 20 * 4 + SIMG_HISTORY_METADATA_OVERHEAD_BYTES);

    const withUrl = estimateSimgBytes({
      width: 10,
      height: 20,
      dataUrl: "data:image/png;base64,AAAA",
    });
    assert.equal(withUrl, base + "data:image/png;base64,AAAA".length);

    const override = estimateSimgBytes({ width: 10, height: 20, rgbaByteLength: 1024 });
    assert.equal(override, 1024 + SIMG_HISTORY_METADATA_OVERHEAD_BYTES);
  });

  it("formats byte sizes readably", () => {
    assert.equal(formatSimgBytes(0), "0 B");
    assert.equal(formatSimgBytes(-5), "0 B");
    assert.equal(formatSimgBytes(512), "512 B");
    assert.equal(formatSimgBytes(2048), "2.0 KB");
    assert.equal(formatSimgBytes(2 * 1024 * 1024), "2.0 MB");
  });
});

describe("pushSimgCapture, removeSimgCapture, clearSimgHistory", () => {
  it("prepends valid captures newest-first without mutating prior history", () => {
    const initial = [];
    const r1 = pushSimgCapture(initial, makeCapture({ id: "a", seq: 1 }));
    assert.equal(r1.accepted, true);
    assert.equal(initial.length, 0);

    const r2 = pushSimgCapture(r1.history, makeCapture({ id: "b", seq: 2 }));
    assert.equal(r2.accepted, true);
    assert.deepEqual(
      r2.history.map((x) => x.id),
      ["b", "a"],
    );
    assert.equal(r2.totalBytes, totalSimgHistoryBytes(r2.history));
  });

  it("replaces an existing entry with the same ID and moves it to the front", () => {
    let history = [];
    history = pushSimgCapture(history, makeCapture({ id: "a", seq: 1, rowsReceived: 10 })).history;
    history = pushSimgCapture(history, makeCapture({ id: "b", seq: 2, rowsReceived: 20 })).history;
    const updated = pushSimgCapture(history, makeCapture({ id: "a", seq: 3, rowsReceived: 50 }));
    assert.equal(updated.accepted, true);
    assert.deepEqual(
      updated.history.map((x) => x.id),
      ["a", "b"],
    );
    assert.equal(updated.history[0].rowsReceived, 50);
  });

  it("enforces maxItems budget and evicts oldest captures", () => {
    let history = [];
    let last;
    for (let i = 1; i <= 5; i += 1) {
      last = pushSimgCapture(history, makeCapture({ id: `c-${i}`, seq: i }), {
        maxItems: 3,
      });
      assert.equal(last.accepted, true);
      history = last.history;
    }
    assert.deepEqual(
      history.map((x) => x.id),
      ["c-5", "c-4", "c-3"],
    );
    assert.deepEqual(last.evictedIds, ["c-2"]);
  });

  it("enforces maxBytes budget and evicts oldest captures", () => {
    // Each 10x10 capture is 400 + 256 = 656 bytes.
    const oneSize = estimateSimgBytes({ width: 10, height: 10 });
    const budget = oneSize * 2 + 10;

    let history = [];
    history = pushSimgCapture(history, makeCapture({ id: "1", width: 10, height: 10, rowsReceived: 10 }), { maxBytes: budget }).history;
    history = pushSimgCapture(history, makeCapture({ id: "2", width: 10, height: 10, rowsReceived: 10 }), { maxBytes: budget }).history;
    const r3 = pushSimgCapture(history, makeCapture({ id: "3", width: 10, height: 10, rowsReceived: 10 }), { maxBytes: budget });

    assert.equal(r3.accepted, true);
    assert.deepEqual(
      r3.history.map((x) => x.id),
      ["3", "2"],
    );
    assert.deepEqual(r3.evictedIds, ["1"]);
    assert.ok(r3.totalBytes <= budget);
  });

  it("rejects single captures that exceed maxBytes without dropping existing history", () => {
    const existing = pushSimgCapture([], makeCapture({ id: "keep", width: 10, height: 10, rowsReceived: 10 })).history;
    const res = pushSimgCapture(existing, makeCapture({ id: "huge", width: 1000, height: 1000, rowsReceived: 1000 }), {
      maxBytes: 10_000,
    });
    assert.equal(res.accepted, false);
    if (!res.accepted) {
      assert.equal(res.reason, "exceeds_byte_budget");
      assert.deepEqual(
        res.history.map((x) => x.id),
        ["keep"],
      );
    }
  });

  it("rejects captures when budget is zero or negative", () => {
    const res = pushSimgCapture([], makeCapture(), { maxItems: 0 });
    assert.equal(res.accepted, false);
    if (!res.accepted) {
      assert.equal(res.reason, "budget_zero");
    }
    const res2 = pushSimgCapture([], makeCapture(), { maxBytes: 0 });
    assert.equal(res2.accepted, false);
    if (!res2.accepted) {
      assert.equal(res2.reason, "budget_zero");
    }
  });

  it("removes a single capture by ID and clears history cleanly", () => {
    let history = [];
    history = pushSimgCapture(history, makeCapture({ id: "a" })).history;
    history = pushSimgCapture(history, makeCapture({ id: "b" })).history;
    const afterRemove = removeSimgCapture(history, "a");
    assert.deepEqual(
      afterRemove.map((x) => x.id),
      ["b"],
    );
    assert.equal(history.length, 2);
    assert.deepEqual(clearSimgHistory(), []);
    assert.deepEqual(removeSimgCapture(null, "a"), []);
  });

  it("exposes sensible positive default limits", () => {
    assert.ok(DEFAULT_SIMG_HISTORY_MAX_ITEMS >= 1);
    assert.ok(DEFAULT_SIMG_HISTORY_MAX_BYTES >= 1024 * 1024);
  });
});
