import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  buildExportFilename,
  formatByteRate,
  formatDecoderEventsCsv,
  formatDecoderEventsJsonl,
} from "../src/lib/exportFormat.ts";

const SAMPLE_EVENTS = [
  {
    id: "ev-1",
    timestampMs: Date.UTC(2026, 11, 26, 7, 54, 4, 123),
    decoderId: "aprs",
    freqHz: 144_800_000,
    message: 'EA5ABC · "beacon, home"',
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
];

describe("formatDecoderEventsJsonl", () => {
  it("returns empty string for no events", () => {
    assert.equal(formatDecoderEventsJsonl([]), "");
  });

  it("emits one valid JSON object per line with ISO timestamp and nullable fields", () => {
    const out = formatDecoderEventsJsonl(SAMPLE_EVENTS);
    const lines = out.split("\n");
    assert.equal(lines.length, 2);

    const first = JSON.parse(lines[0]);
    assert.equal(first.decoderId, "aprs");
    assert.equal(first.freqHz, 144_800_000);
    assert.equal(first.snrDb, 18.4);
    assert.equal(first.timestampUtc, "2026-12-26T07:54:04.123Z");
    assert.equal(first.source, "event");

    const second = JSON.parse(lines[1]);
    assert.equal(second.decoderId, "scon");
    assert.equal(second.freqHz, null);
    assert.equal(second.snrDb, -2.5);
  });
});

describe("formatDecoderEventsCsv", () => {
  it("returns empty string for no events", () => {
    assert.equal(formatDecoderEventsCsv([]), "");
  });

  it("emits RFC 4180 CSV header and properly escapes quotes and commas", () => {
    const out = formatDecoderEventsCsv(SAMPLE_EVENTS);
    const lines = out.split("\n");
    assert.equal(lines.length, 3);
    assert.equal(lines[0], "timestamp_utc,decoder,freq_hz,message,snr_db,source");
    assert.equal(
      lines[1],
      '2026-12-26T07:54:04.123Z,aprs,144800000,"EA5ABC · ""beacon, home""",18.40,event',
    );
    assert.equal(
      lines[2],
      "2026-12-26T07:54:10.000Z,scon,,128 I/Q symbols (flags 0x1),-2.50,scon",
    );
  });

  it("handles newlines inside event messages", () => {
    const out = formatDecoderEventsCsv([
      {
        id: "ev-nl",
        timestampMs: Date.UTC(2026, 0, 1, 0, 0, 0),
        decoderId: "ais",
        message: "line1\nline2",
        source: "event",
      },
    ]);
    assert.equal(
      out,
      'timestamp_utc,decoder,freq_hz,message,snr_db,source\n2026-01-01T00:00:00.000Z,ais,,"line1\nline2",,event',
    );
  });
});

describe("formatByteRate", () => {
  it("formats B/s, KB/s, MB/s, and guards invalid inputs", () => {
    assert.equal(formatByteRate(0), "0 B/s");
    assert.equal(formatByteRate(-100), "0 B/s");
    assert.equal(formatByteRate(Number.NaN), "0 B/s");
    assert.equal(formatByteRate(512.4), "512 B/s");
    assert.equal(formatByteRate(1536), "1.5 KB/s");
    assert.equal(formatByteRate(2.5 * 1024 * 1024), "2.50 MB/s");
  });
});

describe("buildExportFilename", () => {
  it("produces deterministic UTC timestamped filenames", () => {
    const now = Date.UTC(2026, 11, 26, 7, 54, 4, 999);
    assert.equal(
      buildExportFilename("cq-studio-events", "jsonl", now),
      "cq-studio-events-20261226T075404Z.jsonl",
    );
    assert.equal(
      buildExportFilename("cq studio/events", ".csv", now),
      "cq-studio-events-20261226T075404Z.csv",
    );
  });
});
