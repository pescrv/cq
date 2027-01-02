/**
 * Live `SYNC` polling loop helpers for `cq-sentinel serve`.
 *
 * The backend uses an explicit request/burst model: `source.start` emits a
 * single burst, and sending binary `b"SYNC"` pulls fresh `SFFT` + `SMTR`
 * frames from live IQ on demand without an unsolicited background push timer.
 */

export const SYNC_FRAME_BYTES: Uint8Array = new Uint8Array([0x53, 0x59, 0x4e, 0x43]); // ASCII "SYNC"

/** Live waterfall refresh: 10 Hz. */
export const SYNC_INTERVAL_MS = 100;
export const DEFAULT_MAX_SYNC_BUFFERED_BYTES = 64 * 1024;

export interface ShouldSendSyncInput {
  connected: boolean;
  running: boolean;
  frozen: boolean;
  serverPushActive?: boolean;
  bufferedAmount?: number;
  maxBufferedBytes?: number;
}

/**
 * Gate live `SYNC` polling so slow links cannot build unbounded WebSocket send queues.
 */
export function shouldSendSync({
  connected,
  running,
  frozen,
  serverPushActive = false,
  bufferedAmount = 0,
  maxBufferedBytes = DEFAULT_MAX_SYNC_BUFFERED_BYTES,
}: ShouldSendSyncInput): boolean {
  if (!connected || !running || frozen || serverPushActive) {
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
