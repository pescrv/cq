/**
 * Live `SYNC` polling loop helpers for `cq-sentinel serve`.
 *
 * The backend uses an explicit request/burst model: `source.start` emits a
 * single burst, and sending binary `b"SYNC"` pulls fresh `SFFT` + `SMTR`
 * frames from live IQ on demand without an unsolicited background push timer.
 */

export const SYNC_FRAME_BYTES: Uint8Array = new Uint8Array([0x53, 0x59, 0x4e, 0x43]); // ASCII "SYNC"

export type SyncRateHz = 0 | 5 | 10 | 20;

export interface SyncRatePreset {
  readonly label: string;
  readonly rateHz: SyncRateHz;
}

/** Curated live waterfall refresh presets shown in the Studio toolbar. */
export const SYNC_RATE_PRESETS: readonly SyncRatePreset[] = [
  { label: "Off", rateHz: 0 },
  { label: "5 Hz", rateHz: 5 },
  { label: "10 Hz", rateHz: 10 },
  { label: "20 Hz", rateHz: 20 },
];

export const DEFAULT_SYNC_RATE_HZ: SyncRateHz = 10;
export const MIN_SYNC_RATE_HZ = 1;
export const MAX_SYNC_RATE_HZ = 60;
export const DEFAULT_MAX_SYNC_BUFFERED_BYTES = 64 * 1024;

export interface ShouldSendSyncInput {
  connected: boolean;
  running: boolean;
  frozen: boolean;
  bufferedAmount?: number;
  maxBufferedBytes?: number;
}

/** Return `true` when `rateHz` matches one of the curated presets. */
export function isSyncRatePreset(rateHz: unknown): rateHz is SyncRateHz {
  return (
    typeof rateHz === "number" &&
    SYNC_RATE_PRESETS.some((preset) => preset.rateHz === rateHz)
  );
}

/** Clamp a positive refresh rate to the safe `[MIN_SYNC_RATE_HZ, MAX_SYNC_RATE_HZ]` window. */
export function clampSyncRateHz(rateHz: number): number {
  if (!Number.isFinite(rateHz) || rateHz <= 0) {
    return 0;
  }
  return Math.min(MAX_SYNC_RATE_HZ, Math.max(MIN_SYNC_RATE_HZ, rateHz));
}

/**
 * Compute the polling interval in milliseconds for a requested `SYNC` rate in Hz.
 * Returns `null` when polling is disabled (`<= 0` or non-finite).
 */
export function computeSyncIntervalMs(rateHz: number): number | null {
  const clamped = clampSyncRateHz(rateHz);
  if (clamped === 0) {
    return null;
  }
  return Math.max(16, Math.round(1000 / clamped));
}

/**
 * Gate live `SYNC` polling so slow links cannot build unbounded WebSocket send queues.
 */
export function shouldSendSync({
  connected,
  running,
  frozen,
  bufferedAmount = 0,
  maxBufferedBytes = DEFAULT_MAX_SYNC_BUFFERED_BYTES,
}: ShouldSendSyncInput): boolean {
  if (!connected || !running || frozen) {
    return false;
  }
  if (!Number.isFinite(maxBufferedBytes) || maxBufferedBytes <= 0) {
    return false;
  }
  if (!Number.isFinite(bufferedAmount) || bufferedAmount < 0) {
    return false;
  }
  return bufferedAmount < maxBufferedBytes;
}
