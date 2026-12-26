import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  addBookmark,
  bookmarkKey,
  BOOKMARKS_STORAGE_KEY,
  dedupeBookmarks,
  DEFAULT_BOOKMARKS,
  deserializeBookmarks,
  formatFreqShortMhz,
  isValidDemodMode,
  loadBookmarks,
  MAX_FREQ_HZ,
  parseFreqInputHz,
  removeBookmark,
  saveBookmarks,
  serializeBookmarks,
  validateBookmark,
} from "../src/lib/bookmarks.ts";

describe("DEFAULT_BOOKMARKS (ITU Region 1 / ES)", () => {
  it("contains curated valid presets with unique (freqHz, mode) keys", () => {
    assert.ok(DEFAULT_BOOKMARKS.length >= 9);
    for (const entry of DEFAULT_BOOKMARKS) {
      assert.equal(entry.builtin, true);
      assert.ok(validateBookmark(entry), `invalid preset: ${entry.id}`);
    }
    assert.equal(dedupeBookmarks(DEFAULT_BOOKMARKS).length, DEFAULT_BOOKMARKS.length);
  });

  it("includes expected key frequencies", () => {
    const freqs = new Set(DEFAULT_BOOKMARKS.map((b) => b.freqHz));
    assert.ok(freqs.has(99_900_000)); // FM 99.9 MHz
    assert.ok(freqs.has(118_000_000)); // Airband low
    assert.ok(freqs.has(137_100_000)); // NOAA APT
    assert.ok(freqs.has(137_900_000)); // Meteor-M2 LRPT
    assert.ok(freqs.has(144_800_000)); // 2m APRS
    assert.ok(freqs.has(145_500_000)); // 2m Calling
    assert.ok(freqs.has(1_090_000_000)); // ADS-B 1090
    assert.ok(freqs.has(7_074_000)); // 40m FT8
    assert.ok(freqs.has(14_074_000)); // 20m FT8
  });
});

describe("parseFreqInputHz & formatFreqShortMhz", () => {
  it("parses MHz for values < 10000 and Hz for values >= 10000", () => {
    assert.equal(parseFreqInputHz("145.500"), 145_500_000);
    assert.equal(parseFreqInputHz(" 7.074 "), 7_074_000);
    assert.equal(parseFreqInputHz(1090), 1_090_000_000);
    assert.equal(parseFreqInputHz("144800000"), 144_800_000);
  });

  it("rejects non-positive, NaN, infinite, and out-of-range frequencies", () => {
    assert.equal(parseFreqInputHz(""), null);
    assert.equal(parseFreqInputHz("abc"), null);
    assert.equal(parseFreqInputHz(0), null);
    assert.equal(parseFreqInputHz(-145), null);
    assert.equal(parseFreqInputHz(Infinity), null);
    assert.equal(parseFreqInputHz(MAX_FREQ_HZ + 1), null);
  });

  it("formats frequencies compactly in MHz", () => {
    assert.equal(formatFreqShortMhz(99_900_000), "99.900");
    assert.equal(formatFreqShortMhz(137_100_000), "137.1");
    assert.equal(formatFreqShortMhz(144_800_000), "144.8");
    assert.equal(formatFreqShortMhz(1_090_000_000), "1090.0");
    assert.equal(formatFreqShortMhz(7_074_000), "7.074");
    assert.equal(formatFreqShortMhz(145_512_500), "145.5125");
    assert.equal(formatFreqShortMhz(-1), "—");
  });
});

describe("validateBookmark", () => {
  it("normalizes mode, trims label, and synthesizes id when absent", () => {
    const valid = validateBookmark({
      label: "  Local Repeater  ",
      freqHz: 145_775_000.4,
      mode: "nfm",
      category: " Saved ",
    });
    assert.deepEqual(valid, {
      id: "user-145775000-nfm",
      label: "Local Repeater",
      freqHz: 145_775_000,
      mode: "NFM",
      category: "Saved",
    });
  });

  it("rejects invalid payloads", () => {
    assert.equal(validateBookmark(null), null);
    assert.equal(validateBookmark({ label: "   ", freqHz: 145_500_000, mode: "NFM" }), null);
    assert.equal(validateBookmark({ label: "Bad freq", freqHz: 0, mode: "NFM" }), null);
    assert.equal(
      validateBookmark({ label: "Too high", freqHz: MAX_FREQ_HZ + 10, mode: "NFM" }),
      null,
    );
    assert.equal(validateBookmark({ label: "Bad mode", freqHz: 145_500_000, mode: "PSK99" }), null);
    assert.equal(isValidDemodMode("USB"), true);
    assert.equal(isValidDemodMode("usb"), true);
    assert.equal(isValidDemodMode("DMR"), false);
  });
});

describe("addBookmark, removeBookmark & dedupeBookmarks", () => {
  it("adds valid bookmark and rejects duplicate (freqHz, mode)", () => {
    const res1 = addBookmark([], {
      id: "b1",
      label: "APRS",
      freqHz: 144_800_000,
      mode: "NFM",
    });
    assert.equal(res1.error, null);
    assert.equal(res1.bookmarks.length, 1);

    const dup = addBookmark(res1.bookmarks, {
      id: "b2",
      label: "APRS Duplicate",
      freqHz: 144_800_000,
      mode: "NFM",
    });
    assert.equal(dup.added, null);
    assert.match(dup.error ?? "", /already exists/i);
    assert.equal(dup.bookmarks.length, 1);

    const sameFreqDiffMode = addBookmark(res1.bookmarks, {
      id: "b3",
      label: "APRS AM",
      freqHz: 144_800_000,
      mode: "AM",
    });
    assert.equal(sameFreqDiffMode.error, null);
    assert.equal(sameFreqDiffMode.bookmarks.length, 2);
  });

  it("removes bookmark by id without mutating input array", () => {
    const list = [
      { id: "a", label: "One", freqHz: 7_074_000, mode: "USB" },
      { id: "b", label: "Two", freqHz: 14_074_000, mode: "USB" },
    ];
    const next = removeBookmark(list, "a");
    assert.equal(list.length, 2);
    assert.deepEqual(next.map((x) => x.id), ["b"]);
  });

  it("deduplicates by canonical key keeping first occurrence", () => {
    const deduped = dedupeBookmarks([
      { id: "first", label: "First", freqHz: 145_500_000, mode: "NFM" },
      { id: "second", label: "Second", freqHz: 145_500_000, mode: "NFM" },
    ]);
    assert.equal(deduped.length, 1);
    assert.equal(deduped[0].id, "first");
    assert.equal(bookmarkKey(deduped[0]), "145500000:NFM");
  });
});

describe("serializeBookmarks / deserializeBookmarks / storage safety", () => {
  it("round-trips valid user bookmarks and strips builtins", () => {
    const entries = [
      DEFAULT_BOOKMARKS[0],
      { id: "u1", label: "My Repeater", freqHz: 145_650_000, mode: "NFM" },
    ];
    const json = serializeBookmarks(entries);
    const parsed = deserializeBookmarks(json);
    assert.equal(parsed.length, 1);
    assert.equal(parsed[0].id, "u1");
  });

  it("handles corrupt, empty, and non-array payloads safely", () => {
    assert.deepEqual(deserializeBookmarks(null), []);
    assert.deepEqual(deserializeBookmarks(""), []);
    assert.deepEqual(deserializeBookmarks("{bad json"), []);
    assert.deepEqual(deserializeBookmarks('{"not":"array"}'), []);
    assert.deepEqual(
      deserializeBookmarks(
        JSON.stringify([
          { label: "Invalid", freqHz: -5, mode: "NFM" },
          { id: "ok", label: "Valid", freqHz: 433_500_000, mode: "NFM" },
          { id: "dup", label: "Valid Dup", freqHz: 433_500_000, mode: "NFM" },
        ]),
      ).map((e) => e.id),
      ["ok"],
    );
  });

  it("guards loadBookmarks and saveBookmarks against restricted/throwing storage", () => {
    const mem = new Map();
    const storage = {
      getItem: (k) => mem.get(k) ?? null,
      setItem: (k, v) => mem.set(k, v),
    };
    const items = [{ id: "s1", label: "ISS", freqHz: 145_800_000, mode: "NFM" }];
    assert.equal(saveBookmarks(items, storage), true);
    assert.ok(mem.has(BOOKMARKS_STORAGE_KEY));
    assert.deepEqual(loadBookmarks(storage).map((e) => e.id), ["s1"]);

    const throwing = {
      getItem: () => {
        throw new Error("SecurityError");
      },
      setItem: () => {
        throw new Error("QuotaExceededError");
      },
    };
    assert.deepEqual(loadBookmarks(throwing), []);
    assert.equal(saveBookmarks(items, throwing), false);
    assert.deepEqual(loadBookmarks(null), []);
    assert.equal(saveBookmarks(items, null), false);
  });
});
