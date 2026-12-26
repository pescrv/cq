export interface TuningStepPreset {
  label: string;
  hz: number;
}

export const DEFAULT_TUNING_STEP_HZ = 25_000;

/** Quick-select frequency tuning step preset strip shown in `VfoControls`. */
export const TUNING_STEP_PRESETS: readonly TuningStepPreset[] = [
  { label: "1 kHz", hz: 1_000 },
  { label: "5 kHz", hz: 5_000 },
  { label: "12.5 kHz", hz: 12_500 },
  { label: "25 kHz", hz: 25_000 },
  { label: "100 kHz", hz: 100_000 },
  { label: "1 MHz", hz: 1_000_000 },
];

/** Full tuning step list used in the VFO step `<select>` dropdown. */
export const TUNING_STEP_OPTIONS: readonly TuningStepPreset[] = [
  { label: "10 Hz", hz: 10 },
  { label: "100 Hz", hz: 100 },
  ...TUNING_STEP_PRESETS,
];

/** Return `true` if `hz` matches one of the quick-select step presets. */
export function isTuningStepPreset(hz: number): boolean {
  if (!Number.isFinite(hz)) return false;
  return TUNING_STEP_PRESETS.some((preset) => preset.hz === hz);
}

/** Validate and normalize a tuning step in Hz, falling back when invalid. */
export function resolveTuningStepHz(
  hz: number | null | undefined,
  fallbackHz = DEFAULT_TUNING_STEP_HZ,
): number {
  if (typeof hz === "number" && Number.isFinite(hz) && hz > 0) {
    return Math.round(hz);
  }
  return fallbackHz;
}

/** Format a tuning step size in Hz as a compact human-readable label. */
export function formatStepLabel(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return "—";
  if (hz >= 1_000_000) {
    const mhz = hz / 1_000_000;
    return `${Number.isInteger(mhz) ? mhz : Number(mhz.toFixed(3))} MHz`;
  }
  if (hz >= 1_000) {
    const khz = hz / 1_000;
    return `${Number.isInteger(khz) ? khz : Number(khz.toFixed(3))} kHz`;
  }
  return `${Math.round(hz)} Hz`;
}
