import type { DecoderEventRow } from "../bridge/types";

/**
 * Format decoder / `SCON` event rows as newline-delimited JSON (JSONL).
 * Returns an empty string when `events` is empty.
 */
export function formatDecoderEventsJsonl(events: readonly DecoderEventRow[]): string {
  if (events.length === 0) return "";
  return events
    .map((ev) => {
      const iso = Number.isFinite(ev.timestampMs)
        ? new Date(ev.timestampMs).toISOString()
        : null;
      return JSON.stringify({
        timestampMs: ev.timestampMs,
        timestampUtc: iso,
        decoderId: ev.decoderId,
        freqHz: ev.freqHz ?? null,
        message: ev.message,
        snrDb: ev.snrDb ?? null,
        source: ev.source,
        payload: ev.payload,
      });
    })
    .join("\n");
}

function escapeCsvField(value: string): string {
  if (/[",\r\n]/.test(value)) {
    return `"${value.replaceAll('"', '""')}"`;
  }
  return value;
}

/**
 * Format decoder / `SCON` event rows as RFC 4180 CSV with a header row.
 * Returns an empty string when `events` is empty.
 */
export function formatDecoderEventsCsv(events: readonly DecoderEventRow[]): string {
  if (events.length === 0) return "";
  const header = "timestamp_utc,decoder,freq_hz,message,snr_db,source";
  const rows = events.map((ev) => {
    const iso = Number.isFinite(ev.timestampMs) ? new Date(ev.timestampMs).toISOString() : "";
    const freq = ev.freqHz !== undefined && Number.isFinite(ev.freqHz) ? String(ev.freqHz) : "";
    const snr = ev.snrDb !== undefined && Number.isFinite(ev.snrDb) ? ev.snrDb.toFixed(2) : "";
    return [iso, ev.decoderId, freq, ev.message, snr, ev.source].map(escapeCsvField).join(",");
  });
  return [header, ...rows].join("\n");
}

/**
 * Format a binary throughput rate (bytes/sec) into a compact operator readout.
 */
export function formatByteRate(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return "0 B/s";
  }
  if (bytesPerSec < 1024) {
    return `${Math.round(bytesPerSec)} B/s`;
  }
  if (bytesPerSec < 1024 * 1024) {
    return `${(bytesPerSec / 1024).toFixed(1)} KB/s`;
  }
  return `${(bytesPerSec / (1024 * 1024)).toFixed(2)} MB/s`;
}

/**
 * Build a deterministic, filesystem-safe UTC timestamped export filename.
 */
export function buildExportFilename(
  prefix: string,
  ext: string,
  nowMs: number = Date.now(),
): string {
  const safePrefix = prefix.replace(/[^a-zA-Z0-9_-]/g, "-");
  const safeExt = ext.replace(/^\./, "").replace(/[^a-zA-Z0-9]/g, "");
  const stamp = new Date(nowMs).toISOString().replace(/[-:]/g, "").replace(/\.\d{3}Z$/, "Z");
  return `${safePrefix}-${stamp}.${safeExt}`;
}
