import type { BridgeRemoteState } from "../bridge/types";

/**
 * Determine whether the connected `cq-sentinel serve` session is producing
 * synthetic/simulated IQ data rather than live antenna or recorded samples.
 */
export function isSimulatedEngineState(
  state: BridgeRemoteState | null | undefined,
): boolean {
  if (!state) return false;
  if (state.simulated === true) return true;
  if (state.live?.simulated === true) return true;
  if (state.live?.driver?.trim().toLowerCase() === "sim") return true;
  const source = state.selectedSource?.trim().toLowerCase();
  return Boolean(source && (source === "sim" || source.startsWith("sim:")));
}

/**
 * Human-readable warning shown whenever Studio displays simulated RF data.
 */
export function formatSimulatedBannerText(source?: string | null): string {
  const sourceLabel = source?.trim() ? ` (${source.trim()})` : "";
  return `Synthetic IQ test data${sourceLabel} — NOT live RF from an antenna. Pass --device rtl_tcp://host:port or --device sigmf://path to cq-sentinel serve for real or recorded signals.`;
}
