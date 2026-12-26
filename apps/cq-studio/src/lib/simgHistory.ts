export type SimgCaptureChannels = 1 | 3 | 4;

export const DEFAULT_SIMG_HISTORY_MAX_ITEMS = 12;
export const DEFAULT_SIMG_HISTORY_MAX_BYTES = 32 * 1024 * 1024;
export const SIMG_HISTORY_MAX_DIMENSION = 16384;
export const SIMG_HISTORY_METADATA_OVERHEAD_BYTES = 256;
export const SIMG_HISTORY_MAX_DECODER_LENGTH = 64;

export interface SimgCaptureInput {
  id?: string;
  seq?: number;
  width: number;
  height: number;
  channels: number;
  rowsReceived: number;
  timestampMs: number;
  decoder?: string | null;
  isFinal?: boolean;
  /** Optional encoded PNG/data URL snapshot for lightweight thumbnail preview & export. */
  dataUrl?: string;
  /** Optional explicit backing pixel byte count override. */
  rgbaByteLength?: number;
}

export interface SimgCaptureEntry {
  id: string;
  seq: number;
  width: number;
  height: number;
  channels: SimgCaptureChannels;
  rowsReceived: number;
  timestampMs: number;
  decoder: string;
  isFinal: boolean;
  dataUrl?: string;
  estimatedBytes: number;
}

export interface SimgHistoryOptions {
  /** Maximum number of captures retained in memory (default: 12). */
  maxItems?: number;
  /** Maximum total estimated bytes retained in memory (default: 32 MiB). */
  maxBytes?: number;
}

export type SimgValidationFailureReason =
  | "invalid_width"
  | "invalid_height"
  | "invalid_channels"
  | "invalid_rows_received"
  | "invalid_timestamp";

export type SimgHistoryRejectionReason =
  | SimgValidationFailureReason
  | "exceeds_byte_budget"
  | "budget_zero";

export type SimgMetaValidationResult =
  | {
      valid: true;
      width: number;
      height: number;
      channels: SimgCaptureChannels;
      rowsReceived: number;
      timestampMs: number;
      decoder: string;
    }
  | {
      valid: false;
      reason: SimgValidationFailureReason;
    };

export type SimgHistoryPushResult =
  | {
      accepted: true;
      history: SimgCaptureEntry[];
      entry: SimgCaptureEntry;
      evictedIds: string[];
      totalBytes: number;
    }
  | {
      accepted: false;
      history: SimgCaptureEntry[];
      reason: SimgHistoryRejectionReason;
      totalBytes: number;
    };

function isValidChannels(channels: number): channels is SimgCaptureChannels {
  return channels === 1 || channels === 3 || channels === 4;
}

/**
 * Normalize a decoder label into a compact lowercase identifier.
 * Falls back to `"unknown"` when missing or blank.
 */
export function normalizeSimgDecoder(decoder: unknown): string {
  if (typeof decoder !== "string") return "unknown";
  const trimmed = decoder.trim().toLowerCase();
  if (!trimmed) return "unknown";
  return trimmed.slice(0, SIMG_HISTORY_MAX_DECODER_LENGTH);
}

/**
 * Validate `SIMG` capture dimensions and metadata before retaining in history.
 */
export function validateSimgCaptureMeta(
  input: Pick<SimgCaptureInput, "width" | "height" | "channels" | "rowsReceived" | "timestampMs" | "decoder">,
): SimgMetaValidationResult {
  if (
    !input ||
    !Number.isInteger(input.width) ||
    input.width <= 0 ||
    input.width > SIMG_HISTORY_MAX_DIMENSION
  ) {
    return { valid: false, reason: "invalid_width" };
  }
  if (
    !Number.isInteger(input.height) ||
    input.height <= 0 ||
    input.height > SIMG_HISTORY_MAX_DIMENSION
  ) {
    return { valid: false, reason: "invalid_height" };
  }
  if (!isValidChannels(input.channels)) {
    return { valid: false, reason: "invalid_channels" };
  }
  if (
    !Number.isInteger(input.rowsReceived) ||
    input.rowsReceived < 0 ||
    input.rowsReceived > input.height
  ) {
    return { valid: false, reason: "invalid_rows_received" };
  }
  if (!Number.isFinite(input.timestampMs) || input.timestampMs < 0) {
    return { valid: false, reason: "invalid_timestamp" };
  }

  return {
    valid: true,
    width: input.width,
    height: input.height,
    channels: input.channels,
    rowsReceived: input.rowsReceived,
    timestampMs: Math.trunc(input.timestampMs),
    decoder: normalizeSimgDecoder(input.decoder),
  };
}

/**
 * Estimate memory usage in bytes for a single `SIMG` capture entry.
 * Counts the RGBA raster footprint (or explicit `rgbaByteLength`), optional
 * data URL preview string length, and fixed metadata overhead.
 */
export function estimateSimgBytes(
  capture: Pick<SimgCaptureInput, "width" | "height" | "dataUrl" | "rgbaByteLength">,
): number {
  let pixelBytes = 0;
  if (
    typeof capture.rgbaByteLength === "number" &&
    Number.isFinite(capture.rgbaByteLength) &&
    capture.rgbaByteLength >= 0
  ) {
    pixelBytes = Math.trunc(capture.rgbaByteLength);
  } else if (
    Number.isInteger(capture.width) &&
    capture.width > 0 &&
    Number.isInteger(capture.height) &&
    capture.height > 0
  ) {
    const candidate = capture.width * capture.height * 4;
    pixelBytes = Number.isSafeInteger(candidate) && candidate >= 0 ? candidate : Number.MAX_SAFE_INTEGER;
  }

  const previewBytes = typeof capture.dataUrl === "string" ? capture.dataUrl.length : 0;
  const total = pixelBytes + previewBytes + SIMG_HISTORY_METADATA_OVERHEAD_BYTES;
  return Number.isSafeInteger(total) ? total : Number.MAX_SAFE_INTEGER;
}

/**
 * Sum the estimated byte usage across a capture history list.
 */
export function totalSimgHistoryBytes(history: readonly SimgCaptureEntry[] | null | undefined): number {
  if (!Array.isArray(history)) return 0;
  let total = 0;
  for (const item of history) {
    if (item && Number.isFinite(item.estimatedBytes) && item.estimatedBytes > 0) {
      total += item.estimatedBytes;
    }
  }
  return total;
}

/**
 * Format a byte count into a compact human-readable label.
 */
export function formatSimgBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * Append (prepend as newest-first) a validated `SIMG` capture to a bounded,
 * immutable in-memory history list while enforcing both item count and byte budgets.
 */
export function pushSimgCapture(
  history: readonly SimgCaptureEntry[] | null | undefined,
  input: SimgCaptureInput,
  options: SimgHistoryOptions = {},
): SimgHistoryPushResult {
  const safeHistory = Array.isArray(history) ? history.slice() : [];
  const maxItems =
    typeof options.maxItems === "number" && Number.isFinite(options.maxItems)
      ? Math.trunc(options.maxItems)
      : DEFAULT_SIMG_HISTORY_MAX_ITEMS;
  const maxBytes =
    typeof options.maxBytes === "number" && Number.isFinite(options.maxBytes)
      ? Math.trunc(options.maxBytes)
      : DEFAULT_SIMG_HISTORY_MAX_BYTES;

  const currentBytes = totalSimgHistoryBytes(safeHistory);
  if (maxItems <= 0 || maxBytes <= 0) {
    return {
      accepted: false,
      history: safeHistory,
      reason: "budget_zero",
      totalBytes: currentBytes,
    };
  }

  const meta = validateSimgCaptureMeta(input);
  if (!meta.valid) {
    return {
      accepted: false,
      history: safeHistory,
      reason: meta.reason,
      totalBytes: currentBytes,
    };
  }

  const seq =
    typeof input.seq === "number" && Number.isInteger(input.seq) && input.seq >= 0
      ? input.seq
      : 0;
  const rawId = typeof input.id === "string" ? input.id.trim() : "";
  const id = rawId || `simg-${meta.timestampMs}-${seq}-${meta.width}x${meta.height}`;
  const dataUrl = typeof input.dataUrl === "string" && input.dataUrl.length > 0 ? input.dataUrl : undefined;
  const estimatedBytes = estimateSimgBytes({
    width: meta.width,
    height: meta.height,
    dataUrl,
    rgbaByteLength: input.rgbaByteLength,
  });

  if (estimatedBytes > maxBytes) {
    return {
      accepted: false,
      history: safeHistory,
      reason: "exceeds_byte_budget",
      totalBytes: currentBytes,
    };
  }

  const entry: SimgCaptureEntry = {
    id,
    seq,
    width: meta.width,
    height: meta.height,
    channels: meta.channels,
    rowsReceived: meta.rowsReceived,
    timestampMs: meta.timestampMs,
    decoder: meta.decoder,
    isFinal: Boolean(input.isFinal),
    ...(dataUrl ? { dataUrl } : {}),
    estimatedBytes,
  };

  // Replace existing entry with the same ID if present; keep newest at index 0.
  const next: SimgCaptureEntry[] = [entry, ...safeHistory.filter((item) => item.id !== id)];
  const evictedIds: string[] = [];

  while (next.length > maxItems || totalSimgHistoryBytes(next) > maxBytes) {
    const removed = next.pop();
    if (!removed) break;
    evictedIds.push(removed.id);
  }

  return {
    accepted: true,
    history: next,
    entry,
    evictedIds,
    totalBytes: totalSimgHistoryBytes(next),
  };
}

/**
 * Remove a single capture by ID without mutating the original list.
 */
export function removeSimgCapture(
  history: readonly SimgCaptureEntry[] | null | undefined,
  id: string,
): SimgCaptureEntry[] {
  if (!Array.isArray(history)) return [];
  return history.filter((item) => item.id !== id);
}

/**
 * Return an empty capture history list.
 */
export function clearSimgHistory(): SimgCaptureEntry[] {
  return [];
}
