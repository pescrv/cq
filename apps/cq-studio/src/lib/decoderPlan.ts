import type { BridgeRemoteState, DecoderStatus } from "../bridge/types";

/** One `source.setParams` change. */
export interface GainSetting {
  key: string;
  value: number | boolean;
}

export interface ReceiverSettings {
  freqHz: number;
  /** `null` when unknown: then it is not touched. */
  gain: GainSetting | null;
}

export interface DecoderPlan {
  /** Centre to tune first, or `null` to stay. */
  tuneHz: number | null;
  /** Channel for the decoder, or `null` to let the server choose (AIS uses two). */
  decodeHz: number | null;
  /** Gain to set, or `null` to leave it. */
  gain: GainSetting | null;
  sampleRateHz: number;
  before: ReceiverSettings;
}

/** Share of the captured spectrum in which a second decoder keeps working. */
const USABLE_HALF_SPAN = 0.45;

/** Services that exist on one fixed frequency; the rest can also be decoded at the VFO. */
const FIXED = new Set(["adsb", "ais", "aprs", "ft8", "ft4", "noaa-apt"]);

export function canUseVfo(dec: Pick<DecoderStatus, "module">): boolean {
  return !FIXED.has(dec.module.trim().toLowerCase());
}

/** What to change on the receiver so that `dec` can hear its service. */
export function planDecoder(
  dec: DecoderStatus,
  state: BridgeRemoteState,
  onVfo: boolean,
): DecoderPlan {
  const controls = state.hardwareSchema?.controls ?? [];
  const agc = controls.find((c) => c.key === "agc");
  const manual = controls.find((c) => /gain/i.test(c.key));
  const before: ReceiverSettings = {
    freqHz: state.centerFreq,
    gain:
      agc?.value === true
        ? { key: "agc", value: true }
        : manual && typeof manual.value === "number"
          ? { key: manual.key, value: manual.value }
          : null,
  };
  const plan: DecoderPlan = {
    tuneHz: null,
    decodeHz: null,
    gain: null,
    sampleRateHz: state.sampleRate ?? 0,
    before,
  };
  const isRecording = /^sigmf/i.test(state.selectedSource ?? "");
  if (onVfo || isRecording || dec.defaultFrequency === undefined) return plan;
  plan.tuneHz = dec.defaultFrequency;
  if (dec.module !== "ais") plan.decodeHz = dec.defaultFrequency;
  // Aircraft pulses are weak: a gain chosen for broadcast FM misses them.
  if (dec.module === "adsb" && before.gain) {
    if (agc) plan.gain = { key: "agc", value: true };
    else if (manual?.max !== undefined) plan.gain = { key: manual.key, value: manual.max };
  }
  return plan;
}

/** Enabled decoders that would no longer be received with the centre at `centerHz`. */
export function decodersToStop(
  decoders: readonly DecoderStatus[],
  centerHz: number,
  sampleRateHz: number,
): string[] {
  return decoders
    .filter(
      (d) =>
        d.enabled &&
        (d.frequencies ?? []).some((f) => Math.abs(f - centerHz) > sampleRateHz * USABLE_HALF_SPAN),
    )
    .map((d) => d.instance);
}
