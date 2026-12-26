import type { ConnectionState } from "../bridge/types";

export type HealthTier = "good" | "warn" | "poor" | "unknown";
export type AudioHealthTier = "idle" | "muted" | "good" | "warn" | "poor";

export interface LatencyThresholds {
  goodMaxMs: number;
  warnMaxMs: number;
}

export const DEFAULT_LATENCY_THRESHOLDS: LatencyThresholds = {
  goodMaxMs: 80,
  warnMaxMs: 250,
};

export interface AudioStatusInput {
  enabled: boolean;
  muted: boolean;
  sampleRateHz: number | null;
  queuedMs?: number | null;
  underruns?: number;
}

export interface AudioStatusSummary {
  label: string;
  tier: AudioHealthTier;
  detail: string;
}

/**
 * Classify a WebSocket ping RTT (ms) into a health tier.
 * Non-finite, missing, or negative inputs return `"unknown"`.
 */
export function classifyLatencyHealth(
  rttMs: number | null | undefined,
  thresholds: LatencyThresholds = DEFAULT_LATENCY_THRESHOLDS,
): HealthTier {
  if (rttMs === null || rttMs === undefined || !Number.isFinite(rttMs) || rttMs < 0) {
    return "unknown";
  }
  if (rttMs <= thresholds.goodMaxMs) {
    return "good";
  }
  if (rttMs <= thresholds.warnMaxMs) {
    return "warn";
  }
  return "poor";
}

/**
 * Format connection uptime in milliseconds into a compact operator readout.
 */
export function formatUptime(uptimeMs: number | null | undefined): string {
  if (uptimeMs === null || uptimeMs === undefined || !Number.isFinite(uptimeMs) || uptimeMs < 0) {
    return "—";
  }
  const totalSec = Math.floor(uptimeMs / 1000);
  if (totalSec < 60) {
    return `${totalSec}s`;
  }
  const hours = Math.floor(totalSec / 3600);
  const minutes = Math.floor((totalSec % 3600) / 60);
  const seconds = totalSec % 60;
  if (hours > 0) {
    return `${hours}h ${String(minutes).padStart(2, "0")}m`;
  }
  return `${minutes}m ${String(seconds).padStart(2, "0")}s`;
}

/**
 * Extract the backoff delay in milliseconds from a `CqBridgeClient` reconnect detail
 * string such as `"retry in 2000 ms"`.
 */
export function parseRetryDelayMs(detail: string | null | undefined): number | null {
  if (!detail) return null;
  const match = /retry\s+in\s+(\d+(?:\.\d+)?)\s*ms/i.exec(detail);
  if (!match) return null;
  const value = Number(match[1]);
  return Number.isFinite(value) && value >= 0 ? value : null;
}

/**
 * Format remaining reconnect backoff time in milliseconds for compact UI display.
 */
export function formatReconnectCountdown(remainingMs: number | null | undefined): string {
  if (
    remainingMs === null ||
    remainingMs === undefined ||
    !Number.isFinite(remainingMs) ||
    remainingMs <= 0
  ) {
    return "retrying now";
  }
  if (remainingMs < 1000) {
    return `${Math.round(remainingMs)} ms`;
  }
  return `${(remainingMs / 1000).toFixed(1)}s`;
}

/**
 * Build the compact header badge label for the current WebSocket connection state.
 */
export function formatConnectionBadgeLabel(
  state: ConnectionState,
  detail: string,
  retryRemainingMs?: number | null,
): string {
  if (state === "reconnecting" && retryRemainingMs !== undefined && retryRemainingMs !== null) {
    return `RECONNECTING · ${formatReconnectCountdown(retryRemainingMs)}`;
  }
  return `${state.toUpperCase()}${detail ? ` · ${detail}` : ""}`;
}

function formatSampleRate(sampleRateHz: number): string {
  if (sampleRateHz >= 1000 && sampleRateHz % 1000 === 0) {
    return `${sampleRateHz / 1000} kHz`;
  }
  return `${Math.round(sampleRateHz)} Hz`;
}

/**
 * Format Web Audio playback / jitter-buffer state into a compact status badge summary.
 */
export function formatAudioStatus(input: AudioStatusInput): AudioStatusSummary {
  const hasRate =
    input.sampleRateHz !== null &&
    Number.isFinite(input.sampleRateHz) &&
    input.sampleRateHz > 0;
  const rateText = hasRate ? formatSampleRate(input.sampleRateHz as number) : null;
  const safeUnderruns =
    input.underruns !== undefined && Number.isFinite(input.underruns) && input.underruns > 0
      ? Math.floor(input.underruns)
      : 0;
  const safeQueuedMs =
    input.queuedMs !== undefined &&
    input.queuedMs !== null &&
    Number.isFinite(input.queuedMs) &&
    input.queuedMs >= 0
      ? Math.round(input.queuedMs)
      : null;

  if (!input.enabled) {
    return {
      label: "AUDIO OFF",
      tier: "idle",
      detail: rateText ? `Audio disabled (${rateText} available)` : "Audio output disabled",
    };
  }

  if (input.muted) {
    return {
      label: rateText ? `MUTED · ${rateText}` : "MUTED",
      tier: "muted",
      detail: rateText ? `Audio muted (${rateText})` : "Audio muted",
    };
  }

  if (!hasRate || !rateText) {
    return {
      label: "AUDIO WAIT",
      tier: "idle",
      detail: "Audio enabled — awaiting SAUD frames",
    };
  }

  const parts = [`AUDIO ${rateText}`];
  const detailParts = [`Sample rate ${Math.round(input.sampleRateHz as number)} Hz`];

  if (safeQueuedMs !== null) {
    parts.push(`${safeQueuedMs} ms`);
    detailParts.push(`queued ${safeQueuedMs} ms`);
  }
  if (safeUnderruns > 0) {
    parts.push(`${safeUnderruns}x underrun`);
    detailParts.push(`${safeUnderruns} buffer underrun${safeUnderruns === 1 ? "" : "s"}`);
  }

  let tier: AudioHealthTier = "good";
  if (safeUnderruns >= 3 || (safeQueuedMs !== null && safeQueuedMs > 250)) {
    tier = "poor";
  } else if (safeUnderruns > 0 || (safeQueuedMs !== null && (safeQueuedMs < 15 || safeQueuedMs > 180))) {
    tier = "warn";
  }

  return {
    label: parts.join(" · "),
    tier,
    detail: detailParts.join(", "),
  };
}
