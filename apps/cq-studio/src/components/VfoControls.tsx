import { useEffect, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { BridgeRemoteState, DemodMode } from "../bridge/types";
import { computeSteppedFrequency } from "../lib/keyboard";
import {
  DEFAULT_TUNING_STEP_HZ,
  TUNING_STEP_OPTIONS,
  formatStepLabel,
} from "../lib/tuningSteps";

export interface VfoControlsProps {
  engineState: BridgeRemoteState | null;
  connected: boolean;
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
  onToggleAudio: (enabled: boolean) => void;
  onToggleMute: (muted: boolean) => void;
  onSetVolume: (volume: number) => void;
}

const MODES: DemodMode[] = ["NFM", "WFM", "AM", "SAM", "USB", "LSB", "CW"];

function formatFreqMhz(hz: number | undefined): string {
  if (hz === undefined || !Number.isFinite(hz)) return "";
  return (hz / 1_000_000).toFixed(6);
}

/** Frequency, mode, audio, squelch and gain. */
export default function VfoControls({
  engineState,
  connected,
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
    setFreqInput(formatFreqMhz(centerFreq));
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

  // The readout is also the entry field: Enter tunes, Up/Down step.
  const handleFreqKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      handleStep(e.key === "ArrowUp" ? 1 : -1, e.shiftKey);
    } else if (e.key === "Escape") {
      setFreqInput(formatFreqMhz(centerFreq));
    }
  };

  const tunable = connected && centerFreq !== undefined;
  const running = connected && Boolean(engineState?.running);
  const audioLabel = !audioEnabled ? "Audio off" : audioMuted ? "Muted" : "Audio on";

  return (
    <div className="vfo-controls">
      <form className="vfo-readout" onSubmit={handleFreqSubmit}>
        <input
          className="vfo-input mono"
          type="text"
          inputMode="decimal"
          value={freqInput}
          onChange={(e) => setFreqInput(e.target.value)}
          onFocus={(e) => e.target.select()}
          onBlur={() => setFreqInput(formatFreqMhz(centerFreq))}
          onKeyDown={handleFreqKeyDown}
          placeholder="—"
          aria-label="Frequency in MHz"
          spellCheck={false}
          disabled={!tunable}
        />
        <span className="vfo-unit">MHz</span>
      </form>

      <div className="vfo-step-btns">
        <button
          type="button"
          className={`btn${seekDirection === -1 ? " btn-primary" : ""}`}
          disabled={!running}
          onClick={() => onSeek(-1)}
          title="Seek previous station (Shift+←)"
          aria-label="Seek previous station"
        >
          ⏮
        </button>
        <button
          type="button"
          className="btn"
          disabled={!tunable}
          onClick={() => handleStep(-1)}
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
          disabled={!tunable}
          onClick={() => handleStep(1)}
          aria-label={`Increase frequency by ${formatStepLabel(stepHz)}`}
        >
          +
        </button>
        <button
          type="button"
          className={`btn${seekDirection === 1 ? " btn-primary" : ""}`}
          disabled={!running}
          onClick={() => onSeek(1)}
          title="Seek next station (Shift+→)"
          aria-label="Seek next station"
        >
          ⏭
        </button>
      </div>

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

      <div className="control-row">
        <button
          type="button"
          className={`btn control-toggle${audioEnabled && !audioMuted ? " spectrum-btn-active" : ""}`}
          aria-pressed={audioEnabled}
          disabled={!connected}
          onClick={() => (audioEnabled && audioMuted ? onToggleMute(false) : onToggleAudio(!audioEnabled))}
        >
          {audioLabel}
        </button>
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
        <span className="mono muted control-value">{Math.round(audioVolume * 100)}%</span>
      </div>

      <div className="control-row">
        <button
          type="button"
          className={`btn control-toggle${squelchEnabled ? " spectrum-btn-active" : ""}`}
          aria-pressed={squelchEnabled}
          disabled={!connected}
          onClick={() => onSetSquelch(!squelchEnabled, squelchLevel)}
        >
          Squelch
        </button>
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
        <span className="mono muted control-value">{squelchLevel.toFixed(0)} dB</span>
      </div>

      <div className="control-row">
        <span className="control-toggle control-label">{gainControl?.label ?? "RF Gain"}</span>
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
        <span className="mono muted control-value">
          {currentGain.toFixed(0)} {gainControl?.unit ?? "dB"}
        </span>
      </div>
    </div>
  );
}
