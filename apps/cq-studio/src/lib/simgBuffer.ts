import type { SIMG } from "../bridge/types";

export const SIMG_ALLOWED_CHANNELS = [1, 3, 4] as const;
export const DEFAULT_SIMG_MAX_WIDTH = 8192;
export const DEFAULT_SIMG_MAX_HEIGHT = 16384;
export const DEFAULT_SIMG_MAX_SEQ_HISTORY = 16384;

/** Opaque black RGBA as one native-endian word. */
const OPAQUE_BLACK = new Uint32Array(new Uint8Array([0, 0, 0, 255]).buffer)[0]!;

export type SimgRejectionReason =
  | "invalid_width"
  | "invalid_row_count"
  | "invalid_row_index"
  | "row_out_of_bounds"
  | "invalid_channels"
  | "truncated_pixels"
  | "width_mismatch"
  | "channel_mismatch"
  | "duplicate_seq"
  | "duplicate_rows";

export type SimgPushResult =
  | {
      accepted: true;
      didReset: boolean;
      rowIndex: number;
      rowCount: number;
      writtenRows: number;
      width: number;
      height: number;
      channels: number;
    }
  | {
      accepted: false;
      reason: SimgRejectionReason;
      duplicate: boolean;
    };

export interface SimgBufferOptions {
  /** Maximum permitted image width in pixels. */
  maxWidth?: number;
  /** Maximum permitted total image height in rows (`rowIndex + rowCount`). */
  maxHeight?: number;
  /** Maximum number of sequence numbers remembered for duplicate detection. */
  maxSeqHistory?: number;
  /** When false (default), already-populated rows are preserved and duplicates rejected. */
  allowOverwrite?: boolean;
  /** When true, a valid tile with a different width or channel count resets the buffer. */
  resetOnFormatChange?: boolean;
}

export interface SimgBufferStats {
  width: number;
  height: number;
  channels: number;
  tiles: number;
  duplicates: number;
  rejected: number;
  receivedRows: number;
  seq: number;
  timestampMs: number;
  isFinal: boolean;
}

function isSupportedChannels(channels: number): boolean {
  return channels === 1 || channels === 3 || channels === 4;
}

/**
 * Expand a 1-channel grayscale, 3-channel RGB, or 4-channel RGBA `SIMG` tile
 * into a tightly packed RGBA `Uint8ClampedArray`.
 */
export function tileToRgba(
  tile: Pick<SIMG, "width" | "rowCount" | "channels" | "pixels">,
  out?: Uint8ClampedArray,
): Uint8ClampedArray {
  const { width, rowCount, channels, pixels } = tile;
  if (!Number.isInteger(width) || width <= 0) {
    throw new RangeError(`Invalid SIMG width: ${width}`);
  }
  if (!Number.isInteger(rowCount) || rowCount <= 0) {
    throw new RangeError(`Invalid SIMG rowCount: ${rowCount}`);
  }
  if (!isSupportedChannels(channels)) {
    throw new RangeError(`Unsupported SIMG channels: ${channels}`);
  }

  const pixelCount = width * rowCount;
  const expectedInputBytes = pixelCount * channels;
  if (!Number.isSafeInteger(expectedInputBytes) || pixels.byteLength < expectedInputBytes) {
    throw new RangeError(
      `SIMG pixel buffer too small: ${pixels.byteLength} < ${expectedInputBytes}`,
    );
  }
  const requiredLen = pixelCount * 4;
  if (out && out.length < requiredLen) {
    throw new RangeError(`Output RGBA buffer too small: ${out.length} < ${requiredLen}`);
  }
  const dst = out ?? new Uint8ClampedArray(requiredLen);

  for (let i = 0; i < pixelCount; i += 1) {
    const d = i * 4;
    if (channels === 1) {
      const g = pixels[i] ?? 0;
      dst[d] = g;
      dst[d + 1] = g;
      dst[d + 2] = g;
      dst[d + 3] = 255;
    } else if (channels === 3) {
      const s = i * 3;
      dst[d] = pixels[s] ?? 0;
      dst[d + 1] = pixels[s + 1] ?? 0;
      dst[d + 2] = pixels[s + 2] ?? 0;
      dst[d + 3] = 255;
    } else {
      const s = i * 4;
      dst[d] = pixels[s] ?? 0;
      dst[d + 1] = pixels[s + 1] ?? 0;
      dst[d + 2] = pixels[s + 2] ?? 0;
      dst[d + 3] = pixels[s + 3] ?? 255;
    }
  }
  return dst;
}

/**
 * Pure, deterministic progressive row/channel reassembly buffer for `SIMG` tiles.
 * Supports out-of-order row delivery, duplicate sequence/row rejection, bounds
 * validation, and 1ch/3ch/4ch -> RGBA expansion with zero DOM dependencies.
 */
export class SimgRowBuffer {
  private readonly maxWidth: number;
  private readonly maxHeight: number;
  private readonly maxSeqHistory: number;
  private readonly allowOverwrite: boolean;
  private readonly resetOnFormatChange: boolean;

  private seenSeqs = new Set<number>();
  /** Sequence number and row of the newest tile on this connection. */
  private newest: { seq: number | null; rowIndex: number } | null = null;
  private rowPopulated = new Uint8Array(0);

  public width = 0;
  public height = 0;
  public channels = 0;
  public rgba = new Uint8ClampedArray(0);
  public tileCount = 0;
  public duplicateCount = 0;
  public rejectedCount = 0;
  public receivedRows = 0;
  public lastSeq: number | null = null;
  public lastTimestampMs = 0;
  public isFinal = false;

  constructor(options: SimgBufferOptions = {}) {
    this.maxWidth = options.maxWidth ?? DEFAULT_SIMG_MAX_WIDTH;
    this.maxHeight = options.maxHeight ?? DEFAULT_SIMG_MAX_HEIGHT;
    this.maxSeqHistory = options.maxSeqHistory ?? DEFAULT_SIMG_MAX_SEQ_HISTORY;
    this.allowOverwrite = options.allowOverwrite ?? false;
    this.resetOnFormatChange = options.resetOnFormatChange ?? false;
  }

  public reset(): void {
    this.seenSeqs.clear();
    this.newest = null;
    this.rowPopulated = new Uint8Array(0);
    this.width = 0;
    this.height = 0;
    this.channels = 0;
    this.rgba = new Uint8ClampedArray(0);
    this.tileCount = 0;
    this.duplicateCount = 0;
    this.rejectedCount = 0;
    this.receivedRows = 0;
    this.lastSeq = null;
    this.lastTimestampMs = 0;
    this.isFinal = false;
  }

  /** Clear duplicate-sequence tracking (e.g., on reconnect) while keeping rendered pixels. */
  public resetSeenSeqs(): void {
    this.seenSeqs.clear();
    if (this.newest) this.newest.seq = null;
  }

  /**
   * Whether `tile` belongs to another image than the one held: that one was final, or a newer
   * tile goes back up. An image is sent from top to bottom, so late tiles have older numbers.
   */
  public startsNewImage(tile: Pick<SIMG, "seq" | "rowIndex">): boolean {
    if (!this.newest) return false;
    const { seq, rowIndex } = this.newest;
    const isNewer = seq === null || tile.seq > seq;
    return isNewer && (this.isFinal || tile.rowIndex < rowIndex);
  }

  public hasRow(rowIndex: number): boolean {
    return (
      Number.isInteger(rowIndex) &&
      rowIndex >= 0 &&
      rowIndex < this.rowPopulated.length &&
      this.rowPopulated[rowIndex] === 1
    );
  }

  public snapshot(): SimgBufferStats | null {
    if (this.tileCount === 0 || this.lastSeq === null) return null;
    return {
      width: this.width,
      height: this.height,
      channels: this.channels,
      tiles: this.tileCount,
      duplicates: this.duplicateCount,
      rejected: this.rejectedCount,
      receivedRows: this.receivedRows,
      seq: this.lastSeq,
      timestampMs: this.lastTimestampMs,
      isFinal: this.isFinal,
    };
  }

  public push(tile: SIMG): SimgPushResult {
    // 1. Validate tile geometry, channel count, and payload length before mutating state.
    if (!Number.isInteger(tile.width) || tile.width <= 0 || tile.width > this.maxWidth) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "invalid_width", duplicate: false };
    }
    if (!Number.isInteger(tile.rowCount) || tile.rowCount <= 0) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "invalid_row_count", duplicate: false };
    }
    if (!Number.isInteger(tile.rowIndex) || tile.rowIndex < 0) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "invalid_row_index", duplicate: false };
    }
    if (tile.rowCount > this.maxHeight || tile.rowIndex > this.maxHeight - tile.rowCount) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "row_out_of_bounds", duplicate: false };
    }
    if (!isSupportedChannels(tile.channels)) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "invalid_channels", duplicate: false };
    }
    const expectedBytes = tile.width * tile.rowCount * tile.channels;
    if (tile.pixels.byteLength < expectedBytes) {
      this.rejectedCount += 1;
      return { accepted: false, reason: "truncated_pixels", duplicate: false };
    }

    // 2. Reject duplicate sequence numbers before resizing or modifying pixels.
    if (this.seenSeqs.has(tile.seq)) {
      this.duplicateCount += 1;
      return { accepted: false, reason: "duplicate_seq", duplicate: true };
    }

    // 3. Enforce format consistency across tiles (or reset when configured).
    let didReset = false;
    if (this.startsNewImage(tile)) {
      this.reset();
      didReset = true;
    }
    if (this.width !== 0) {
      if (tile.width !== this.width) {
        if (!this.resetOnFormatChange) {
          this.rejectedCount += 1;
          return { accepted: false, reason: "width_mismatch", duplicate: false };
        }
        this.reset();
        didReset = true;
      } else if (tile.channels !== this.channels) {
        if (!this.resetOnFormatChange) {
          this.rejectedCount += 1;
          return { accepted: false, reason: "channel_mismatch", duplicate: false };
        }
        this.reset();
        didReset = true;
      }
    }

    // 4. Reject tiles whose rows are all already populated in strict mode.
    if (!this.allowOverwrite && this.height > 0) {
      let hasNewRow = false;
      const endRow = tile.rowIndex + tile.rowCount;
      for (let r = tile.rowIndex; r < endRow; r += 1) {
        if (r >= this.rowPopulated.length || this.rowPopulated[r] === 0) {
          hasNewRow = true;
          break;
        }
      }
      if (!hasNewRow) {
        this.recordSeq(tile.seq);
        this.duplicateCount += 1;
        return { accepted: false, reason: "duplicate_rows", duplicate: true };
      }
    }

    // 5. Initialize format and grow backing RGBA/mask buffers if needed.
    this.width = tile.width;
    this.channels = tile.channels;
    const neededHeight = tile.rowIndex + tile.rowCount;
    if (neededHeight > this.height) {
      const nextRgba = new Uint8ClampedArray(this.width * neededHeight * 4);
      // Rows that never arrive are black, not transparent.
      new Uint32Array(nextRgba.buffer).fill(OPAQUE_BLACK);
      if (this.rgba.length > 0) {
        nextRgba.set(this.rgba, 0);
      }
      const nextMask = new Uint8Array(neededHeight);
      if (this.rowPopulated.length > 0) {
        nextMask.set(this.rowPopulated, 0);
      }
      this.rgba = nextRgba;
      this.rowPopulated = nextMask;
      this.height = neededHeight;
    }

    // 6. Expand tile pixels into RGBA and write into target rows.
    const rowStrideBytes = this.width * 4;
    const tileRgba = tileToRgba(tile);
    let writtenRows = 0;

    for (let localRow = 0; localRow < tile.rowCount; localRow += 1) {
      const dstRow = tile.rowIndex + localRow;
      const alreadyFilled = this.rowPopulated[dstRow] === 1;
      if (alreadyFilled && !this.allowOverwrite) {
        continue;
      }
      const srcOffset = localRow * rowStrideBytes;
      const dstOffset = dstRow * rowStrideBytes;
      this.rgba.set(tileRgba.subarray(srcOffset, srcOffset + rowStrideBytes), dstOffset);
      if (!alreadyFilled) {
        this.rowPopulated[dstRow] = 1;
        this.receivedRows += 1;
      }
      writtenRows += 1;
    }

    this.recordSeq(tile.seq);
    if (!this.newest || this.newest.seq === null || tile.seq > this.newest.seq) {
      this.newest = { seq: tile.seq, rowIndex: tile.rowIndex };
    }
    this.tileCount += 1;
    this.lastSeq = tile.seq;
    this.lastTimestampMs = tile.timestampMs;
    this.isFinal = this.isFinal || tile.isFinalTile;

    return {
      accepted: true,
      didReset,
      rowIndex: tile.rowIndex,
      rowCount: tile.rowCount,
      writtenRows,
      width: this.width,
      height: this.height,
      channels: this.channels,
    };
  }

  private recordSeq(seq: number): void {
    if (this.maxSeqHistory <= 0) return;
    if (this.seenSeqs.size >= this.maxSeqHistory) {
      const oldest = this.seenSeqs.values().next();
      if (!oldest.done) {
        this.seenSeqs.delete(oldest.value);
      }
    }
    this.seenSeqs.add(seq);
  }
}
