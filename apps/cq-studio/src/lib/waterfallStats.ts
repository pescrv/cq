export const DEFAULT_FPS_WINDOW_SIZE = 30;

/**
 * Rolling FPS estimator backed by monotonic millisecond timestamps.
 * Ignores non-finite timestamps and safely resets its window on clock regression.
 */
export class WaterfallFpsEstimator {
  private readonly maxSamples: number;
  private timestamps: number[] = [];

  constructor(maxSamples: number = DEFAULT_FPS_WINDOW_SIZE) {
    if (!Number.isFinite(maxSamples)) {
      this.maxSamples = DEFAULT_FPS_WINDOW_SIZE;
    } else {
      this.maxSamples = Math.max(2, Math.floor(maxSamples));
    }
  }

  /** Number of timestamps currently retained in the rolling window. */
  get sampleCount(): number {
    return this.timestamps.length;
  }

  /** Record a frame arrival using a monotonic timestamp in milliseconds. */
  recordFrame(timestampMs: number): void {
    if (!Number.isFinite(timestampMs)) {
      return;
    }

    const count = this.timestamps.length;
    if (count > 0 && timestampMs < this.timestamps[count - 1]) {
      // Clock regression detected: restart rolling window from the new sample.
      this.timestamps = [timestampMs];
      return;
    }

    this.timestamps.push(timestampMs);
    if (this.timestamps.length > this.maxSamples) {
      this.timestamps.splice(0, this.timestamps.length - this.maxSamples);
    }
  }

  /**
   * Estimate frames per second from the current rolling window.
   * Returns `null` when fewer than 2 samples exist or elapsed span is non-positive.
   */
  estimateFps(): number | null {
    const count = this.timestamps.length;
    if (count < 2) {
      return null;
    }

    const spanMs = this.timestamps[count - 1] - this.timestamps[0];
    if (!Number.isFinite(spanMs) || spanMs <= 0) {
      return null;
    }

    const fps = ((count - 1) * 1000) / spanMs;
    return Number.isFinite(fps) && fps > 0 ? fps : null;
  }

  /** Clear all recorded frame timestamps. */
  reset(): void {
    this.timestamps = [];
  }
}

/**
 * Format an FPS estimate as a compact readout label (e.g. `"24.0 fps"` or `"—"`).
 */
export function formatFpsLabel(fps: number | null | undefined): string {
  if (fps === null || fps === undefined || !Number.isFinite(fps) || fps <= 0) {
    return "—";
  }
  return `${fps.toFixed(1)} fps`;
}
