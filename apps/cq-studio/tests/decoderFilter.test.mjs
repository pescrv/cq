import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  extractDecoderKinds,
  filterDecoderEvents,
  summarizeDecoderCounts,
} from "../src/lib/decoderFilter.ts";

const SAMPLE_EVENTS = [
  {
    id: "ev-1",
    timestampMs: Date.UTC(2026, 11, 26, 7, 54, 4, 123),
    decoderId: "aprs",
    freqHz: 144_800_000,
    message: "EA5ABC-9 beacon home",
    snrDb: 18.4,
    source: "event",
  },
  {
    id: "ev-2",
    timestampMs: Date.UTC(2026, 11, 26, 7, 54, 10, 0),
    decoderId: "scon",
    message: "128 I/Q symbols (flags 0x1)",
    snrDb: -2.5,
    source: "scon",
  },
  {
    id: "ev-3",
    timestampMs: Date.UTC(2026, 11, 26, 7, 55, 0, 0),
    decoderId: "AIS",
    message: "MMSI 224123456 SOG 12.1kt",
    snrDb: 9.2,
    source: "event",
  },
  {
    id: "ev-4",
    timestampMs: Date.UTC(2026, 11, 26, 7, 56, 0, 0),
    decoderId: "aprs",
    message: "WX station Valencia",
    source: "event",
  },
];

describe("extractDecoderKinds", () => {
  it("returns sorted unique lowercase decoder names", () => {
    assert.deepEqual(extractDecoderKinds(SAMPLE_EVENTS), ["ais", "aprs", "scon"]);
  });

  it("handles empty, null, and malformed entries safely", () => {
    assert.deepEqual(extractDecoderKinds([]), []);
    assert.deepEqual(extractDecoderKinds(null), []);
    assert.deepEqual(extractDecoderKinds(undefined), []);
    assert.deepEqual(
      extractDecoderKinds([
        null,
        undefined,
        { decoderId: "  " },
        { decoder: "FT8" },
        { decoderId: "ft8" },
        { decoderId: "CW" },
      ]),
      ["cw", "ft8"],
    );
  });
});

describe("filterDecoderEvents", () => {
  it("returns all valid events when no filters are active", () => {
    assert.equal(filterDecoderEvents(SAMPLE_EVENTS).length, 4);
    assert.equal(filterDecoderEvents(SAMPLE_EVENTS, { decoder: "all", query: "   " }).length, 4);
  });

  it("filters by decoder kind case-insensitively", () => {
    const out = filterDecoderEvents(SAMPLE_EVENTS, { decoder: "APRS" });
    assert.deepEqual(
      out.map((e) => e.id),
      ["ev-1", "ev-4"],
    );
  });

  it("performs case-insensitive substring search across decoder, message, summary, and raw payload", () => {
    const byMsg = filterDecoderEvents(SAMPLE_EVENTS, { query: "mmsi" });
    assert.deepEqual(
      byMsg.map((e) => e.id),
      ["ev-3"],
    );

    const byDecoder = filterDecoderEvents(SAMPLE_EVENTS, { query: "scon" });
    assert.deepEqual(
      byDecoder.map((e) => e.id),
      ["ev-2"],
    );

    const extended = [
      { id: "s1", decoderId: "adsb", summary: "AAL123 FL340", raw: { icao: "A0B1C2" } },
      { id: "s2", decoderId: "pager", summary: "POCSAG msg", raw: "ALERT CODE 42" },
    ];
    assert.deepEqual(
      filterDecoderEvents(extended, { query: "fl340" }).map((e) => e.id),
      ["s1"],
    );
    assert.deepEqual(
      filterDecoderEvents(extended, { query: "a0b1c2" }).map((e) => e.id),
      ["s1"],
    );
    assert.deepEqual(
      filterDecoderEvents(extended, { query: "code 42" }).map((e) => e.id),
      ["s2"],
    );
  });

  it("handles optional minSnrDb threshold and excludes missing/non-finite SNR values", () => {
    const out = filterDecoderEvents(SAMPLE_EVENTS, { minSnrDb: 9 });
    assert.deepEqual(
      out.map((e) => e.id),
      ["ev-1", "ev-3"],
    );

    const nonFinite = [
      { id: "ok", decoderId: "aprs", message: "ok", snrDb: 5 },
      { id: "nan", decoderId: "aprs", message: "nan", snrDb: Number.NaN },
      { id: "inf", decoderId: "aprs", message: "inf", snrDb: Number.POSITIVE_INFINITY },
      { id: "missing", decoderId: "aprs", message: "none" },
    ];
    assert.deepEqual(
      filterDecoderEvents(nonFinite, { minSnrDb: 0 }).map((e) => e.id),
      ["ok"],
    );
    // Non-finite minSnrDb is ignored safely
    assert.equal(filterDecoderEvents(nonFinite, { minSnrDb: Number.NaN }).length, 4);
    assert.equal(
      filterDecoderEvents(nonFinite, { minSnrDb: Number.NEGATIVE_INFINITY }).length,
      4,
    );
  });

  it("combines decoder, query, and minSnrDb filters", () => {
    const out = filterDecoderEvents(SAMPLE_EVENTS, {
      decoder: "aprs",
      query: "ea5abc",
      minSnrDb: 10,
    });
    assert.deepEqual(
      out.map((e) => e.id),
      ["ev-1"],
    );
  });

  it("handles circular raw payloads and empty/null inputs without throwing", () => {
    const circular = { self: null };
    circular.self = circular;
    const out = filterDecoderEvents(
      [null, { id: "c1", decoderId: "test", message: "hello", raw: circular }],
      { query: "hello" },
    );
    assert.deepEqual(
      out.map((e) => e.id),
      ["c1"],
    );
    assert.deepEqual(filterDecoderEvents(null, { query: "x" }), []);
    assert.deepEqual(filterDecoderEvents([], { decoder: "aprs" }), []);
  });
});

describe("summarizeDecoderCounts", () => {
  it("counts total and per-decoder occurrences case-insensitively", () => {
    assert.deepEqual(summarizeDecoderCounts(SAMPLE_EVENTS), {
      total: 4,
      byDecoder: {
        aprs: 2,
        scon: 1,
        ais: 1,
      },
    });
  });

  it("buckets missing decoder names as unknown and handles empty/null inputs", () => {
    assert.deepEqual(summarizeDecoderCounts([]), { total: 0, byDecoder: {} });
    assert.deepEqual(summarizeDecoderCounts(null), { total: 0, byDecoder: {} });
    assert.deepEqual(summarizeDecoderCounts([null, { message: "orphan" }, { decoderId: "CW" }]), {
      total: 2,
      byDecoder: { unknown: 1, cw: 1 },
    });
  });
});
