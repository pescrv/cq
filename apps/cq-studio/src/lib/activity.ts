/**
 * The radio does one thing at a time: either it is a radio, or one decoder owns it.
 * Which one is derived from the server's enabled decoders; this module says what to
 * send to go from one to another and how to put the receiver back.
 */
import type { BridgeRemoteState, DecoderStatus, DemodMode } from "../bridge/types";
import { CHANNEL_WIDTH_HZ } from "./bandSignal";
import { tr } from "./i18n";
import type { UiLevel } from "./uiLevel";

export type TabId = "radio" | "planes" | "ships" | "aprs" | "satellite" | "more";

/** Activities with their own tab. */
export const TABS: readonly { tab: Exclude<TabId, "radio" | "more">; module: string }[] = [
  { tab: "planes", module: "adsb" },
  { tab: "ships", module: "ais" },
  { tab: "aprs", module: "aprs" },
  { tab: "satellite", module: "meteor-lrpt" },
];

/** Activities listed under "More". NOAA APT is deliberately not offered. */
export const MORE: readonly { module: string; label: string }[] = [
  { module: "acars", label: "ACARS" },
  { module: "pocsag", label: "POCSAG" },
  { module: "vor", label: "VOR" },
  { module: "lora", label: "LoRa" },
  { module: "dmr", label: "DMR" },
  { module: "ft8", label: "FT8" },
  { module: "ft4", label: "FT4" },
  { module: "cw", label: "CW" },
];

/** Services without a fixed channel: they can also decode what the radio is tuned to. */
export const VFO_MODULES = ["dmr", "pocsag", "lora", "acars"] as const;

/** Lowest rate that holds the whole Mode S signal. */
export const ADSB_MIN_RATE_HZ = 2_000_000;
const ADSB_RATE_HZ = 2_048_000;

export function moduleLabel(module: string): string {
  const tab = TABS.find((t) => t.module === module)?.tab;
  if (tab) return tr(`tab.${tab}`);
  return MORE.find((m) => m.module === module)?.label ?? module.toUpperCase();
}

export function tabOf(module: string | null): TabId {
  if (module === null) return "radio";
  if (module === "noaa-apt") return "satellite";
  return TABS.find((t) => t.module === module)?.tab ?? "more";
}

/** What the server is doing. Another client may run several decoders: the first listed wins. */
export function activeModule(decoders: readonly DecoderStatus[]): string | null {
  const on = decoders.filter((d) => d.enabled).map((d) => d.module);
  const order = [...TABS.map((t) => t.module), ...MORE.map((m) => m.module)];
  return order.find((m) => on.includes(m)) ?? on[0] ?? null;
}

/**
 * The satellite view can be looked at without receiving, and so can any other that has
 * something to show while the source is stopped: the radio is left alone.
 */
export const SATELLITE_MODULE = "meteor-lrpt";

/** What is on screen: the activity the radio is doing, unless another view is being looked at. */
export function viewOf(running: string | null, browsing: string | null): string | null {
  // A running satellite decoder is the satellite view already.
  if (browsing === null || (tabOf(browsing) === "satellite" && tabOf(running) === "satellite")) return running;
  return browsing;
}

/** Who has the receiver, and what is on screen. The same answer at every level. */
export interface TunerOwnership {
  owner: "radio" | "decoder" | "sweep";
  /** The activity that owns it (or is being switched to), `null` for the radio or a sweep. */
  module: string | null;
  /** A manual tune is not free: it has to release the receiver first. */
  locked: boolean;
  /** Activity on screen, `null` for the radio. */
  view: string | null;
  /** A view being looked at that the radio is not doing. */
  browsing: string | null;
}

export interface OwnershipContext {
  connected: boolean;
  level: UiLevel;
  /** The activity being switched to; `undefined` when the server is the authority. */
  pending?: string | null;
  browsing: string | null;
}

export function tunerOwnership(state: BridgeRemoteState | null, context: OwnershipContext): TunerOwnership {
  const { connected, level, pending, browsing } = context;
  if (!connected) return { owner: "radio", module: null, locked: false, view: null, browsing: null };
  const module = pending !== undefined ? pending : activeModule(state?.decoders ?? []);
  const sweeping = pending === undefined && Boolean(state?.live?.sweep?.active);
  const owner = sweeping ? "sweep" : module === null ? "radio" : "decoder";
  const view = viewOf(module, browsing);
  return {
    owner,
    module,
    // Full can move the VFO inside the span under its decoders; the other levels are exclusive.
    locked: owner === "sweep" || (owner === "decoder" && level !== "full"),
    view,
    browsing: view === module ? null : view,
  };
}

/** Share of the sample rate on each side of the centre that is usable. */
const USABLE_SPAN = 0.42;
/** AIS listens on both channels, not on the frequency between them. */
const AIS_CHANNELS_HZ = [161_975_000, 162_025_000];

/**
 * Whether a decoder fits in what is being captured now, so it can start beside whatever
 * runs without retuning. `false` means starting it takes a retune.
 */
export function inSpan(
  decoder: Pick<DecoderStatus, "module" | "defaultFrequency" | "bandwidthHz">,
  state: Pick<BridgeRemoteState, "centerFreq" | "sampleRate">,
): boolean {
  const { module, defaultFrequency } = decoder;
  if (defaultFrequency === undefined) return false;
  if (module === "adsb" && state.sampleRate < ADSB_MIN_RATE_HZ) return false;
  const channels = module === "ais" ? AIS_CHANNELS_HZ : [defaultFrequency];
  const half = (decoder.bandwidthHz ?? CHANNEL_WIDTH_HZ[module] ?? 12_500) / 2;
  return channels.every((hz) => Math.abs(hz - state.centerFreq) + half <= USABLE_SPAN * state.sampleRate);
}

export type Compatibility = "on" | "in-span" | "retune" | "out-of-range";

export function compatibility(
  decoder: DecoderStatus,
  state: Pick<BridgeRemoteState, "centerFreq" | "sampleRate">,
): Compatibility {
  if (decoder.enabled) return "on";
  if (decoder.unavailable) return "out-of-range";
  return inSpan(decoder, state) ? "in-span" : "retune";
}

export interface GainSetting {
  key: string;
  value: number | boolean;
}

/** The receiver as the user left it in Radio. */
export interface RadioSettings {
  freqHz: number;
  /** Frequency of the VFO, which is what the user calls the station. */
  stationHz: number;
  mode: string | null;
  gain: GainSetting | null;
  sampleRateHz: number;
}

function control(state: BridgeRemoteState, match: (key: string) => boolean) {
  return (state.hardwareSchema?.controls ?? []).find((c) => match(c.key));
}

function currentGain(state: BridgeRemoteState): GainSetting | null {
  if (control(state, (k) => k === "agc")?.value === true) return { key: "agc", value: true };
  const manual = control(state, (k) => /gain/i.test(k));
  return manual && typeof manual.value === "number" ? { key: manual.key, value: manual.value } : null;
}

export function readRadio(state: BridgeRemoteState): RadioSettings {
  const offset = state.vfos.find((v) => v.name === state.selectedVfo)?.offset ?? 0;
  return {
    freqHz: state.centerFreq,
    stationHz: state.centerFreq + offset,
    mode: state.radio.mode ?? null,
    gain: currentGain(state),
    sampleRateHz: state.sampleRate,
  };
}

export type Step =
  | { type: "decoder"; instance: string; enabled: boolean; freqHz?: number }
  | { type: "sampleRate"; hz: number }
  | { type: "tune"; hz: number }
  | { type: "offset"; hz: number }
  | { type: "mode"; mode: DemodMode | string }
  | { type: "gain"; key: string; value: number | boolean };

/** A recording has its own frequency, rate and gain: the server refuses to change them. */
function isRecording(state: BridgeRemoteState): boolean {
  return /^sigmf/i.test(state.selectedSource ?? "");
}

function gainStep(state: BridgeRemoteState, gain: GainSetting | null): Step[] {
  const now = currentGain(state);
  if (!gain || (now?.key === gain.key && now.value === gain.value)) return [];
  return [{ type: "gain", key: gain.key, value: gain.value }];
}

function vfoOffset(state: BridgeRemoteState): number {
  return state.vfos.find((v) => v.name === state.selectedVfo)?.offset ?? 0;
}

/** Audio follows the VFO, so it has to move when the centre does. */
function offsetStep(state: BridgeRemoteState, hz: number): Step[] {
  return hz === vfoOffset(state) ? [] : [{ type: "offset", hz }];
}

/** Put the receiver back to `saved`, sending only what differs. */
export function restoreSteps(state: BridgeRemoteState, saved: RadioSettings | null): Step[] {
  if (!saved || isRecording(state)) return [];
  const steps: Step[] = [];
  if (saved.sampleRateHz > 0 && saved.sampleRateHz !== state.sampleRate) {
    steps.push({ type: "sampleRate", hz: saved.sampleRateHz });
  }
  if (saved.freqHz !== state.centerFreq) steps.push({ type: "tune", hz: saved.freqHz });
  steps.push(...offsetStep(state, saved.stationHz - saved.freqHz));
  if (saved.mode && saved.mode !== state.radio.mode) steps.push({ type: "mode", mode: saved.mode });
  return [...steps, ...gainStep(state, saved.gain)];
}

/**
 * Where to tune for one channel. A dongle puts its DC spike and low-frequency noise at the
 * centre, so the channel goes a quarter of the sample rate below it when it fits there; the
 * server mixes it down from `freqHz`. Same rule as `plan_lo_hz` in cq-sentinel.
 */
export function centreFor(
  module: string,
  channelHz: number,
  rateHz: number,
  widthHz = CHANNEL_WIDTH_HZ[module] ?? 12_500,
): number {
  // The centre between the two AIS channels already carries neither.
  if (module === "ais") return channelHz;
  const half = widthHz / 2;
  const shift = Math.round(rateHz / 4);
  return half < shift && shift + half < 0.42 * rateHz ? channelHz + shift : channelHz;
}

export interface Target {
  module: string;
  /** Decode the frequency the radio is on instead of the service's own. */
  onVfo?: boolean;
}

/**
 * Everything to send to make the radio do `target` (`null`: be a radio again).
 * `saved` is what the radio was last doing as a radio.
 */
export function switchSteps(
  state: BridgeRemoteState,
  target: Target | null,
  saved: RadioSettings | null,
): Step[] {
  const decoders = state.decoders ?? [];
  const stop: Step[] = decoders
    .filter((d) => d.enabled && d.module !== target?.module)
    .map((d) => ({ type: "decoder", instance: d.instance, enabled: false }));
  if (!target) return [...stop, ...restoreSteps(state, saved)];

  const dec = decoders.find((d) => d.module === target.module);
  if (!dec) return [];
  const enable: Step = { type: "decoder", instance: dec.instance, enabled: true };
  const channel = target.onVfo ? readRadio(state).stationHz : dec.defaultFrequency;
  if (isRecording(state) || channel === undefined) return [...stop, enable];

  const steps = [...stop];
  let rate = target.onVfo ? state.sampleRate : saved?.sampleRateHz || state.sampleRate;
  if (dec.module === "adsb" && rate < ADSB_MIN_RATE_HZ) rate = ADSB_RATE_HZ;
  if (rate !== state.sampleRate) steps.push({ type: "sampleRate", hz: rate });
  const centre = centreFor(dec.module, channel, rate, dec.bandwidthHz);
  if (centre !== state.centerFreq) steps.push({ type: "tune", hz: centre });
  steps.push(...offsetStep(state, channel - centre));
  // AIS uses two channels: the server picks both when none is named.
  if (dec.module !== "ais") enable.freqHz = channel;
  if (target.onVfo) return [...steps, enable];
  // Aircraft pulses are weak: a gain chosen for broadcast FM misses them.
  let gain = saved?.gain ?? null;
  if (dec.module === "adsb") {
    const manual = control(state, (k) => /gain/i.test(k));
    if (control(state, (k) => k === "agc")) gain = { key: "agc", value: true };
    else if (manual?.max !== undefined) gain = { key: manual.key, value: manual.max };
  }
  steps.push(...gainStep(state, gain));
  return [...steps, enable];
}

/** The parts of the bridge client a switch needs. */
export interface RadioPort {
  getState(): Promise<BridgeRemoteState>;
  stopSweep(): Promise<unknown>;
  setDecoderEnabled(instance: string, enabled: boolean, freqHz?: number): Promise<unknown>;
  setSourceParam(key: string, value: unknown): Promise<unknown>;
  tune(freq: number, vfo?: string): Promise<unknown>;
  setRadioMode(mode: string, radioName?: string): Promise<unknown>;
  setVfoOffset(offset: number, vfo?: string): Promise<unknown>;
}

async function send(port: RadioPort, state: BridgeRemoteState, steps: readonly Step[]) {
  for (const step of steps) {
    switch (step.type) {
      case "decoder":
        await port.setDecoderEnabled(step.instance, step.enabled, step.freqHz);
        break;
      case "sampleRate":
        await port.setSourceParam("sampleRate", step.hz);
        break;
      case "tune":
        await port.tune(step.hz, state.selectedVfo);
        break;
      case "offset":
        // Only what is heard depends on it: a refusal must not stop the decoder.
        await port.setVfoOffset(step.hz, state.selectedVfo).catch(() => undefined);
        break;
      case "mode":
        await port.setRadioMode(step.mode, state.radio.instance);
        break;
      case "gain":
        await port.setSourceParam(step.key, step.value);
        break;
    }
  }
}

/**
 * Switch activity from the server's current state. If any step fails the receiver is put
 * back and the error is thrown.
 */
export async function switchActivity(
  port: RadioPort,
  target: Target | null,
  saved: RadioSettings | null,
  remember: (radio: RadioSettings) => void,
): Promise<void> {
  let state = await port.getState();
  // A sweep owns the tuning: what it is on now is a hop, not what to return to. Stopping it
  // puts the earlier frequency and sample rate back. It may have ended on its own meanwhile.
  if (state.live?.sweep?.active) {
    await port.stopSweep().catch(() => undefined);
    state = await port.getState();
  }
  let before = saved;
  // Coming from Radio, the receiver as it is now is what to return to.
  if (!activeModule(state.decoders ?? [])) {
    before = readRadio(state);
    remember(before);
  }
  try {
    await send(port, state, switchSteps(state, target, before));
  } catch (err) {
    if (target) {
      // Best effort: the original error is the one worth reporting.
      try {
        const now = await port.getState();
        await send(port, now, switchSteps(now, null, before));
      } catch {
        /* ignore */
      }
    }
    throw err;
  }
}

/** Put the radio back after a source failure took an activity with it. */
export async function restoreRadio(port: RadioPort, saved: RadioSettings): Promise<void> {
  const state = await port.getState();
  // A running activity owns the radio: the server, or another client, put it back.
  if (activeModule(state.decoders ?? [])) return;
  await send(port, state, restoreSteps(state, saved));
}

const STORAGE_PREFIX = "cq-studio.radio.v1:";

/** Survives a reload, so "back to <station>" still works. Kept per server. */
export function loadRadio(storage: Pick<Storage, "getItem">, url: string): RadioSettings | null {
  try {
    const v = JSON.parse(storage.getItem(STORAGE_PREFIX + url) ?? "null") as Partial<RadioSettings> | null;
    if (!v || !Number.isFinite(v.freqHz) || !Number.isFinite(v.sampleRateHz)) return null;
    const gain = v.gain;
    return {
      freqHz: v.freqHz as number,
      stationHz: Number.isFinite(v.stationHz) ? (v.stationHz as number) : (v.freqHz as number),
      mode: typeof v.mode === "string" ? v.mode : null,
      gain:
        gain && typeof gain.key === "string" && ["number", "boolean"].includes(typeof gain.value)
          ? { key: gain.key, value: gain.value }
          : null,
      sampleRateHz: v.sampleRateHz as number,
    };
  } catch {
    return null;
  }
}

export function saveRadio(storage: Pick<Storage, "setItem">, url: string, radio: RadioSettings): void {
  try {
    storage.setItem(STORAGE_PREFIX + url, JSON.stringify(radio));
  } catch {
    /* storage full or blocked */
  }
}
