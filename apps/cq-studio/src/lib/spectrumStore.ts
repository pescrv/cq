import type { SFFT, SMTR } from "../bridge/types.ts";

export type SfftListener = (frame: SFFT, seq: number) => void;

/**
 * Lightweight mutable store for high-rate binary spectrum and meter frames.
 * Keeps `SFFT` / `SMTR` / `frameCount` off React's render path so canvas views
 * can render inside `requestAnimationFrame` while DOM widgets poll at ~5 Hz.
 */
export class SpectrumStore {
  private latestSfft: SFFT | null = null;
  private latestSmtr: SMTR | null = null;
  private sfftSeq = 0;
  private frameCount = 0;
  private lastSfftAtMs = 0;
  private readonly sfftListeners = new Set<SfftListener>();

  pushSfft(frame: SFFT, nowMs: number = Date.now()): number {
    this.latestSfft = frame;
    this.sfftSeq += 1;
    this.lastSfftAtMs = nowMs;
    const seq = this.sfftSeq;
    for (const listener of this.sfftListeners) {
      listener(frame, seq);
    }
    return seq;
  }

  pushSmtr(frame: SMTR): void {
    this.latestSmtr = frame;
  }

  incrementFrameCount(): number {
    this.frameCount += 1;
    return this.frameCount;
  }

  getLatestSfft(): SFFT | null {
    return this.latestSfft;
  }

  getLatestSmtr(): SMTR | null {
    return this.latestSmtr;
  }

  getSfftSeq(): number {
    return this.sfftSeq;
  }

  getFrameCount(): number {
    return this.frameCount;
  }

  getLastSfftAtMs(): number {
    return this.lastSfftAtMs;
  }

  subscribeSfft(listener: SfftListener): () => void {
    this.sfftListeners.add(listener);
    return () => {
      this.sfftListeners.delete(listener);
    };
  }

  reset(): void {
    this.latestSfft = null;
    this.latestSmtr = null;
    this.sfftSeq = 0;
    this.frameCount = 0;
    this.lastSfftAtMs = 0;
  }
}

export const spectrumStore = new SpectrumStore();
