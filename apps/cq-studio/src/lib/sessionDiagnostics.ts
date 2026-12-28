import type { ConnectionState } from "../bridge/types";
import {
  classifyLatencyHealth,
  formatAudioStatus,
  formatUptime,
  type AudioHealthTier,
  type HealthTier,
} from "./connectionHealth";
import { formatByteRate } from "./exportFormat";
import { formatSimgBytes } from "./simgHistory";

export interface SimgHistoryDiagnostics {
  count: number;
  bytes: number;
}

export interface ViewportDiagnostics {
  width: number;
  height: number;
}

export interface DiagnosticsAudioInput {
  enabled: boolean;
  muted: boolean;
  sampleRateHz: number | null;
  queuedMs?: number | null;
  underruns?: number;
}

export interface DiagnosticsSnapshotInput {
  capturedAtMs?: number;
  endpointUrl: string;
  connectionState: ConnectionState;
  connectionDetail?: string | null;
  pingRttMs?: number | null;
  bytesPerSec?: number | null;
  uptimeMs?: number | null;
  thinStream?: boolean;
  frameCount?: number | null;
  audio: DiagnosticsAudioInput;
  centerFreqHz?: number | null;
  mode?: string | null;
  selectedSource?: string | null;
  running?: boolean | null;
  simulated?: boolean;
  replay?: boolean;
  activeDecoderCount?: number | null;
  totalDecoderCount?: number | null;
  decoderEventCount?: number | null;
  simgHistory?: SimgHistoryDiagnostics | null;
  userAgent?: string | null;
  viewport?: ViewportDiagnostics | null;
}

export interface DiagnosticsSnapshot {
  capturedAt: string;
  endpointUrl: string;
  connection: {
    state: ConnectionState;
    detail: string | null;
    rttMs: number | null;
    latencyTier: HealthTier;
    uptimeMs: number | null;
    bytesPerSec: number;
    thinStream: boolean;
    frameCount: number;
  };
  radio: {
    centerFreqHz: number | null;
    mode: string | null;
    source: string | null;
    running: boolean | null;
    simulated: boolean;
    /** Present when the source is a recording being replayed. */
    replay?: true;
  };
  audio: {
    enabled: boolean;
    muted: boolean;
    sampleRateHz: number | null;
    queuedMs: number | null;
    underruns: number;
    statusLabel: string;
    tier: AudioHealthTier;
  };
  decoders: {
    activeCount: number;
    totalCount: number;
    eventCount: number;
  };
  simgHistory: SimgHistoryDiagnostics;
  client: {
    userAgent: string | null;
    viewport: ViewportDiagnostics | null;
  };
}

function toNonNegativeFinite(value: number | null | undefined): number | null {
  if (value === null || value === undefined || !Number.isFinite(value) || value < 0) {
    return null;
  }
  return value;
}

function toNonNegativeInt(value: number | null | undefined): number {
  const num = toNonNegativeFinite(value);
  return num === null ? 0 : Math.floor(num);
}

/**
 * Strip query strings, URL fragments, and `user:pass@` credentials from an
 * endpoint URL so diagnostics snapshots never leak tokens or secrets.
 */
export function sanitizeEndpointUrl(url: string): string {
  const trimmed = url.trim();
  if (!trimmed) return "";

  try {
    const parsed = new URL(trimmed);
    parsed.username = "";
    parsed.password = "";
    parsed.search = "";
    parsed.hash = "";
    return parsed.toString();
  } catch {
    // Fallback for malformed URLs: still strip fragment, query, and userinfo.
    const withoutFragment = trimmed.split("#")[0] ?? "";
    const withoutQuery = withoutFragment.split("?")[0] ?? "";
    return withoutQuery.replace(/^([a-z][a-z0-9+.-]*:\/\/)[^/@]+@/i, "$1");
  }
}

function sanitizeConnectionDetail(detail: string | null | undefined): string | null {
  if (!detail) return null;
  const trimmed = detail.trim();
  if (!trimmed) return null;
  return trimmed.replace(/(?:wss?|https?):\/\/[^\s]+/gi, (match) => sanitizeEndpointUrl(match));
}

function sanitizeViewport(
  viewport: ViewportDiagnostics | null | undefined,
): ViewportDiagnostics | null {
  if (!viewport) return null;
  const width = toNonNegativeFinite(viewport.width);
  const height = toNonNegativeFinite(viewport.height);
  if (width === null || height === null || width === 0 || height === 0) {
    return null;
  }
  return {
    width: Math.round(width),
    height: Math.round(height),
  };
}

/**
 * Build a clean, secret-free JSON-serializable diagnostics snapshot for the
 * current CQ Studio session.
 */
export function buildDiagnosticsSnapshot(input: DiagnosticsSnapshotInput): DiagnosticsSnapshot {
  const capturedAtMs =
    input.capturedAtMs !== undefined && Number.isFinite(input.capturedAtMs)
      ? input.capturedAtMs
      : Date.now();
  const rttMs = toNonNegativeFinite(input.pingRttMs);
  const uptimeMs = toNonNegativeFinite(input.uptimeMs);
  const bytesPerSec = toNonNegativeFinite(input.bytesPerSec) ?? 0;
  const centerFreqHz = toNonNegativeFinite(input.centerFreqHz);
  const sampleRateHz = toNonNegativeFinite(input.audio.sampleRateHz);
  const queuedMs = toNonNegativeFinite(input.audio.queuedMs);
  const underruns = toNonNegativeInt(input.audio.underruns);

  const audioSummary = formatAudioStatus({
    enabled: input.audio.enabled,
    muted: input.audio.muted,
    sampleRateHz,
    queuedMs,
    underruns,
  });

  const userAgent = input.userAgent?.trim() ? input.userAgent.trim() : null;
  const mode = input.mode?.trim() ? input.mode.trim().toUpperCase() : null;
  const source = input.selectedSource?.trim() ? input.selectedSource.trim() : null;

  return {
    capturedAt: new Date(capturedAtMs).toISOString(),
    endpointUrl: sanitizeEndpointUrl(input.endpointUrl),
    connection: {
      state: input.connectionState,
      detail: sanitizeConnectionDetail(input.connectionDetail),
      rttMs: rttMs !== null ? Math.round(rttMs) : null,
      latencyTier: classifyLatencyHealth(rttMs),
      uptimeMs: uptimeMs !== null ? Math.round(uptimeMs) : null,
      bytesPerSec: Math.round(bytesPerSec),
      thinStream: Boolean(input.thinStream),
      frameCount: toNonNegativeInt(input.frameCount),
    },
    radio: {
      centerFreqHz: centerFreqHz !== null ? Math.round(centerFreqHz) : null,
      mode,
      source,
      running: typeof input.running === "boolean" ? input.running : null,
      simulated: Boolean(input.simulated),
      ...(input.replay ? { replay: true as const } : {}),
    },
    audio: {
      enabled: Boolean(input.audio.enabled),
      muted: Boolean(input.audio.muted),
      sampleRateHz: sampleRateHz !== null ? Math.round(sampleRateHz) : null,
      queuedMs: queuedMs !== null ? Math.round(queuedMs) : null,
      underruns,
      statusLabel: audioSummary.label,
      tier: audioSummary.tier,
    },
    decoders: {
      activeCount: toNonNegativeInt(input.activeDecoderCount),
      totalCount: toNonNegativeInt(input.totalDecoderCount),
      eventCount: toNonNegativeInt(input.decoderEventCount),
    },
    simgHistory: {
      count: toNonNegativeInt(input.simgHistory?.count),
      bytes: toNonNegativeInt(input.simgHistory?.bytes),
    },
    client: {
      userAgent,
      viewport: sanitizeViewport(input.viewport),
    },
  };
}

function formatFrequencyHz(freqHz: number | null): string {
  if (freqHz === null) return "—";
  if (freqHz >= 1_000_000) {
    return `${(freqHz / 1_000_000).toFixed(6)} MHz`;
  }
  if (freqHz >= 1_000) {
    return `${(freqHz / 1_000).toFixed(3)} kHz`;
  }
  return `${freqHz} Hz`;
}

/**
 * Format a `DiagnosticsSnapshot` into compact human-readable text suitable
 * for pasting into bug reports.
 */
export function formatDiagnosticsText(snapshot: DiagnosticsSnapshot): string {
  const connParts: string[] = [snapshot.connection.state];
  if (snapshot.connection.detail) {
    connParts.push(`(${snapshot.connection.detail})`);
  }

  const metricParts: string[] = [];
  if (snapshot.connection.rttMs !== null) {
    metricParts.push(`RTT ${snapshot.connection.rttMs} ms [${snapshot.connection.latencyTier}]`);
  }
  if (snapshot.connection.uptimeMs !== null) {
    metricParts.push(`up ${formatUptime(snapshot.connection.uptimeMs)}`);
  }
  metricParts.push(formatByteRate(snapshot.connection.bytesPerSec));

  const radioParts: string[] = [formatFrequencyHz(snapshot.radio.centerFreqHz)];
  if (snapshot.radio.mode) {
    radioParts.push(snapshot.radio.mode);
  }
  const radioMeta: string[] = [];
  if (snapshot.radio.source) {
    radioMeta.push(`source: ${snapshot.radio.source}`);
  }
  if (snapshot.radio.running !== null) {
    radioMeta.push(snapshot.radio.running ? "running" : "stopped");
  }
  if (snapshot.radio.simulated) {
    radioMeta.push("SIMULATED");
  }
  if (snapshot.radio.replay) {
    radioMeta.push("RECORDING");
  }
  const radioLine =
    radioMeta.length > 0 ? `${radioParts.join(" ")} (${radioMeta.join(", ")})` : radioParts.join(" ");

  const lines: string[] = [
    `CQ Studio Diagnostics (${snapshot.capturedAt})`,
    `Endpoint:   ${snapshot.endpointUrl || "—"}`,
    `Connection: ${connParts.join(" ")} · ${metricParts.join(", ")}`,
    `Stream:     ${snapshot.connection.thinStream ? "thin" : "full"}, ${snapshot.connection.frameCount} frames`,
    `Radio:      ${radioLine}`,
    `Audio:      ${snapshot.audio.statusLabel} (${snapshot.audio.tier})`,
    `Decoders:   ${snapshot.decoders.activeCount}/${snapshot.decoders.totalCount} active, ${snapshot.decoders.eventCount} events`,
    `SIMG Hist:  ${snapshot.simgHistory.count} item${snapshot.simgHistory.count === 1 ? "" : "s"} (${formatSimgBytes(snapshot.simgHistory.bytes)})`,
  ];

  const clientParts: string[] = [];
  if (snapshot.client.viewport) {
    clientParts.push(`${snapshot.client.viewport.width}×${snapshot.client.viewport.height}`);
  }
  if (snapshot.client.userAgent) {
    clientParts.push(snapshot.client.userAgent);
  }
  if (clientParts.length > 0) {
    lines.push(`Client:     ${clientParts.join(" · ")}`);
  }

  return lines.join("\n");
}
