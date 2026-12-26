import { useEffect, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { BridgeRemoteState, DemodMode } from "../bridge/types";
import { computeSteppedFrequency } from "../lib/keyboard";
import {
  DEFAULT_TUNING_STEP_HZ,
  TUNING_STEP_OPTIONS,
  TUNING_STEP_PRESETS,
  formatStepLabel,
} from "../lib/tuningSteps";

export interface VfoControlsProps {
  engineState: BridgeRemoteState | null;
  connected: boolean;
  thinStream: boolean;
  audioEnabled: boolean;
  audioMuted: boolean;
  audioVolume: number;
  stepHz?: number;
  seekDirection: -1 | 1 | null;
  onSeek: (direction: -1 | 1) => void;
  onStepChange?: (stepHz: number) => void;
  onTune: (freqHz: number) => void;
  onSetMode: (mode: DemodMode) => void;
  onSetSquelch: (enabled: boolean, levelDb: number) => void;
  onSetGain: (key: string, gainDb: number) => void;
  onToggleThinStream: (enabled: boolean) => void;
  onToggleAudio: (enabled: boolean) => void;
  onToggleMute: (muted: boolean) => void;
  onSetVolume: (volume: number) => void;
}

const MODES: DemodMode[] = ["NFM", "WFM", "AM", "SAM", "USB", "LSB", "CW"];

function formatFreqMhz(hz: number | undefined): string {
  if (hz === undefined || !Number.isFinite(hz)) return "—.——————";
  return (hz / 1_000_000).toFixed(6);
}

/**
 * VFO frequency stepper, mode selector, squelch slider, gain control,
 * Thin-Stream toggle, and live audio controls bound to `CqBridgeClient`.
 */
export default function VfoControls({
  engineState,
  connected,
  thinStream,
  audioEnabled,
  audioMuted,
  audioVolume,
  stepHz: controlledStepHz,
  onStepChange,
  seekDirection,
  onSeek,
  onTune,
  onSetMode,
  onSetSquelch,
  onSetGain,
  onToggleThinStream,
  onToggleAudio,
  onToggleMute,
  onSetVolume,
}: VfoControlsProps) {
  const [localStepHz, setLocalStepHz] = useState(DEFAULT_TUNING_STEP_HZ);
  const stepHz = controlledStepHz ?? localStepHz;
  const setStepHz = (next: number) => {
    setLocalStepHz(next);
    onStepChange?.(next);
  };
  const [freqInput, setFreqInput] = useState("");
  const [localGain, setLocalGain] = useState(30);

  const centerFreq = engineState?.centerFreq;
  const activeMode = (engineState?.radio.mode?.toUpperCase() ?? "NFM") as DemodMode;
  const squelchEnabled = Boolean(engineState?.radio.squelchEnabled);
  const squelchLevel = engineState?.radio.squelchLevel ?? -60;

  // Locate a numeric gain control from hardwareSchema when available
  const gainControl = engineState?.hardwareSchema?.controls.find((c) =>
    /gain/i.test(c.key) || /gain/i.test(c.label),
  );
  const gainKey = gainControl?.key ?? "gain";
  const gainMin = gainControl?.min ?? 0;
  const gainMax = gainControl?.max ?? 50;
  const gainStep = gainControl?.step ?? 1;
  const currentGain =
    typeof gainControl?.value === "number" && Number.isFinite(gainControl.value)
      ? gainControl.value
      : localGain;

  useEffect(() => {
    if (centerFreq !== undefined && Number.isFinite(centerFreq)) {
      setFreqInput((centerFreq / 1_000_000).toFixed(6));
    }
  }, [centerFreq]);

  const handleStep = (direction: -1 | 1, fast = false) => {
    if (!connected || centerFreq === undefined) return;
    const next = computeSteppedFrequency(centerFreq, direction, stepHz, fast);
    if (next !== null) {
      onTune(next);
    }
  };

  const handleFreqSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!connected) return;
    const raw = Number(freqInput.trim());
    if (!Number.isFinite(raw) || raw <= 0) return;
    // Values >= 10000 are interpreted as Hz; smaller values as MHz
    const freqHz = raw >= 10_000 ? raw : raw * 1_000_000;
    onTune(Math.round(freqHz));
  };

  const handleFreqKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (!connected || centerFreq === undefined) return;
    // Shift+Left/Right is the global Seek shortcut: let it bubble.
    if (e.shiftKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) return;
    if (e.key === "ArrowUp" || e.key === "ArrowRight") {
      e.preventDefault();
      handleStep(1, e.shiftKey);
    } else if (e.key === "ArrowDown" || e.key === "ArrowLeft") {
      e.preventDefault();
      handleStep(-1, e.shiftKey);
    }
  };

  return (
    <div className="vfo-controls">
      <div className="vfo-readout-row">
        <div
          className="vfo-readout mono"
          tabIndex={connected && centerFreq !== undefined ? 0 : -1}
          role="spinbutton"
          aria-label="Center frequency in MHz. Use arrow keys to step, Shift+Up/Down for 10x, Shift+Left/Right to seek."
          aria-valuenow={centerFreq !== undefined && Number.isFinite(centerFreq) ? centerFreq : undefined}
          aria-valuetext={`${formatFreqMhz(centerFreq)} MHz`}
          aria-disabled={!connected || centerFreq === undefined}
          onKeyDown={handleFreqKeyDown}
        >
          {formatFreqMhz(centerFreq)} <span className="vfo-unit">MHz</span>
        </div>
        <div className="vfo-step-btns">
          <button
            type="button"
            className={`btn${seekDirection === -1 ? " btn-primary" : ""}`}
            disabled={!connected || !engineState?.running}
            onClick={() => onSeek(-1)}
            title="Seek previous station (Shift+←)"
            aria-label="Seek previous station"
          >
            ⏮
          </button>
          <button
            type="button"
            className={`btn${seekDirection === 1 ? " btn-primary" : ""}`}
            disabled={!connected || !engineState?.running}
            onClick={() => onSeek(1)}
            title="Seek next station (Shift+→)"
            aria-label="Seek next station"
          >
            ⏭
          </button>
          <button
            type="button"
            className="btn"
            disabled={!connected || centerFreq === undefined}
            onClick={() => handleStep(-1)}
            title={`Step -${formatStepLabel(stepHz)}`}
            aria-label={`Decrease frequency by ${formatStepLabel(stepHz)}`}
          >
            −
          </button>
          <select
            className="select-mono"
            value={stepHz}
            onChange={(e) => setStepHz(Number(e.target.value))}
            aria-label="Frequency step size"
          >
            {TUNING_STEP_OPTIONS.map((opt) => (
              <option key={opt.hz} value={opt.hz}>
                {opt.label}
              </option>
            ))}
          </select>
          <button
            type="button"
            className="btn"
            disabled={!connected || centerFreq === undefined}
            onClick={() => handleStep(1)}
            title={`Step +${formatStepLabel(stepHz)}`}
            aria-label={`Increase frequency by ${formatStepLabel(stepHz)}`}
          >
            +
          </button>
        </div>
      </div>

      <div className="step-preset-row" role="group" aria-label="Tuning step presets">
        {TUNING_STEP_PRESETS.map((preset) => {
          const active = stepHz === preset.hz;
          return (
            <button
              key={preset.hz}
              type="button"
              className={`step-preset-btn${active ? " step-preset-btn-active" : ""}`}
              aria-pressed={active}
              title={`Set tuning step to ${preset.label} (Shift+Up/Down on the readout: ${formatStepLabel(preset.hz * 10)})`}
              onClick={() => setStepHz(preset.hz)}
            >
              {preset.label}
            </button>
          );
        })}
      </div>

      <form className="freq-form" onSubmit={handleFreqSubmit}>
        <input
          className="url-input freq-input"
          type="text"
          value={freqInput}
          onChange={(e) => setFreqInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "ArrowUp" || e.key === "ArrowDown") {
              handleFreqKeyDown(e);
            }
          }}
          placeholder="145.775000 (MHz or Hz)"
          aria-label="Direct frequency entry"
          spellCheck={false}
          disabled={!connected}
        />
        <button type="submit" className="btn" disabled={!connected}>
          Tune
        </button>
      </form>

      <div className="mode-row" role="group" aria-label="Demodulation mode">
        {MODES.map((mode) => (
          <button
            key={mode}
            type="button"
            className={`mode-btn${activeMode === mode ? " mode-btn-active" : ""}`}
            disabled={!connected}
            aria-pressed={activeMode === mode}
            onClick={() => onSetMode(mode)}
          >
            {mode}
          </button>
        ))}
      </div>

      <div className="control-grid">
        <div className="control-item">
          <div className="control-label-row">
            <label className="control-label" htmlFor="vfo-squelch-toggle">
              <input
                id="vfo-squelch-toggle"
                type="checkbox"
                checked={squelchEnabled}
                disabled={!connected}
                onChange={(e) => onSetSquelch(e.target.checked, squelchLevel)}
              />
              Squelch
            </label>
            <span className="mono muted">{squelchLevel.toFixed(0)} dBFS</span>
          </div>
          <input
            type="range"
            min={-120}
            max={0}
            step={1}
            value={squelchLevel}
            disabled={!connected}
            onChange={(e) => onSetSquelch(squelchEnabled, Number(e.target.value))}
            aria-label="Squelch threshold in dBFS"
          />
        </div>

        <div className="control-item">
          <div className="control-label-row">
            <span className="control-label">
              {gainControl?.label ?? "RF Gain"}
            </span>
            <span className="mono muted">
              {currentGain.toFixed(1)} {gainControl?.unit ?? "dB"}
            </span>
          </div>
          <input
            type="range"
            min={gainMin}
            max={gainMax}
            step={gainStep}
            value={currentGain}
            disabled={!connected}
            onChange={(e) => {
              const val = Number(e.target.value);
              setLocalGain(val);
              onSetGain(gainKey, val);
            }}
            aria-label="RF gain control"
          />
        </div>

        <div className="control-item">
          <div className="control-label-row">
            <label className="control-label" htmlFor="vfo-audio-toggle">
              <input
                id="vfo-audio-toggle"
                type="checkbox"
                checked={audioEnabled}
                disabled={!connected}
                onChange={(e) => onToggleAudio(e.target.checked)}
              />
              Audio (SAUD)
            </label>
            <button
              type="button"
              className="btn btn-xs"
              disabled={!audioEnabled}
              aria-pressed={audioMuted}
              onClick={() => onToggleMute(!audioMuted)}
            >
              {audioMuted ? "Unmute" : "Mute"}
            </button>
          </div>
          <input
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={audioVolume}
            disabled={!audioEnabled}
            onChange={(e) => onSetVolume(Number(e.target.value))}
            aria-label="Audio volume"
          />
        </div>

        <div className="control-item control-item-row">
          <label className="control-label" htmlFor="vfo-thinstream-toggle">
            <input
              id="vfo-thinstream-toggle"
              type="checkbox"
              checked={thinStream}
              onChange={(e) => onToggleThinStream(e.target.checked)}
            />
            Thin-Stream
          </label>
          <span className="mono muted">
            {thinStream ? "15 FPS · 1024 bins" : "full rate"}
          </span>
        </div>
      </div>
    </div>
  );
}
