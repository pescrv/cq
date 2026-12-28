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

/** The server is replaying a recording: what is shown was not received now. */
export function isReplayEngineState(state: BridgeRemoteState | null | undefined): boolean {
  return state?.live?.driver?.trim().toLowerCase() === "sigmf";
}
