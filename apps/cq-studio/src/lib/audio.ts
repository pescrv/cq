import type { SAUD } from "../bridge/types";

export const AUDIO_MAX_LEAD_SEC = 0.25;
export const AUDIO_MIN_BUFFER_SEC = 0.04;

/** Clamp gain volume to `[0, 1]`, treating non-finite values as silence (`0`). */
export function clampVolume(vol: number): number {
  if (!Number.isFinite(vol)) return 0;
  return Math.min(1, Math.max(0, vol));
}

/**
 * Compute the safe number of complete interleaved frames available in a `SAUD` packet.
 * Returns `0` for invalid sample rates, channel counts, or frame counts.
 */
export function computeAvailableAudioFrames(
  frame: Pick<SAUD, "channels" | "frames" | "sampleRateHz" | "pcm">,
): number {
  if (
    !Number.isInteger(frame.channels) ||
    frame.channels <= 0 ||
    !Number.isInteger(frame.frames) ||
    frame.frames <= 0 ||
    !Number.isFinite(frame.sampleRateHz) ||
    frame.sampleRateHz <= 0
  ) {
    return 0;
  }
  return Math.min(frame.frames, Math.floor(frame.pcm.length / frame.channels));
}

/** Copy one interleaved PCM16 channel normalized to `[-1, 1)` into `out`. */
export function fillPcm16Channel(
  pcm: Int16Array,
  sourceChannels: number,
  channelIndex: number,
  frameCount: number,
  out: Float32Array,
): number {
  if (
    !Number.isInteger(sourceChannels) ||
    sourceChannels <= 0 ||
    !Number.isInteger(channelIndex) ||
    channelIndex < 0 ||
    channelIndex >= sourceChannels ||
    !Number.isInteger(frameCount) ||
    frameCount <= 0
  ) {
    return 0;
  }
  const available = Math.min(
    frameCount,
    out.length,
    Math.floor(pcm.length / sourceChannels),
  );
  const count = Math.max(0, available);
  for (let i = 0; i < count; i += 1) {
    out[i] = pcm[i * sourceChannels + channelIndex] / 32768;
  }
  return count;
}

/**
 * Compute jitter-buffered Web Audio start time and next cursor timestamp.
 * Re-anchors to `nowSec + minBufferSec` on underrun or excessive lead.
 */
export function computeAudioStartTime(
  nowSec: number,
  nextTimeSec: number,
  durationSec: number,
  minBufferSec = AUDIO_MIN_BUFFER_SEC,
  maxLeadSec = AUDIO_MAX_LEAD_SEC,
): { startTimeSec: number; nextTimeSec: number } {
  if (!Number.isFinite(nowSec)) {
    return { startTimeSec: 0, nextTimeSec: 0 };
  }
  const safeDuration = Number.isFinite(durationSec) && durationSec > 0 ? durationSec : 0;
  const safeMinBuffer =
    Number.isFinite(minBufferSec) && minBufferSec >= 0 ? minBufferSec : AUDIO_MIN_BUFFER_SEC;
  const safeMaxLead =
    Number.isFinite(maxLeadSec) && maxLeadSec >= safeMinBuffer
      ? maxLeadSec
      : Math.max(AUDIO_MAX_LEAD_SEC, safeMinBuffer);
  const startTimeSec =
    !Number.isFinite(nextTimeSec) || nextTimeSec < nowSec || nextTimeSec > nowSec + safeMaxLead
      ? nowSec + safeMinBuffer
      : nextTimeSec;
  return {
    startTimeSec,
    nextTimeSec: startTimeSec + safeDuration,
  };
}
