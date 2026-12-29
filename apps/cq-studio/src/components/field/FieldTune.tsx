import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { DemodMode, HardwareControlSchema } from "../../bridge/types";
import { BOOKMARKS_CHANGED, DEFAULT_BOOKMARKS, loadBookmarks, formatFreqShortMhz, parseFreqInputHz } from "../../lib/bookmarks";
import { formatHeroMhz } from "../../lib/field";
import { tr, type Key } from "../../lib/i18n";
import { computeSteppedFrequency } from "../../lib/keyboard";
import { TUNING_STEP_OPTIONS, formatStepLabel } from "../../lib/tuningSteps";
import SMeter from "../SMeter";
import type { FieldShellProps } from "./FieldShell";
import { frequencyOf } from "./names";

/** SAM is left out: the six a portable receiver is used in. */
const MODES: DemodMode[] = ["NFM", "WFM", "AM", "USB", "LSB", "CW"];

const HOLD_DELAY_MS = 450;
const HOLD_EVERY_MS = 160;
/** Repeats before the steps grow tenfold. */
const HOLD_FAST_AFTER = 12;

/**
 * Steps add up on what was asked for, not on what the server last reported, and requests go
 * one at a time with only the latest value waiting.
 */
function useStepper(stationHz: number | undefined, send: (hz: number) => Promise<void>) {
  const [aim, setAim] = useState<number | null>(null);
  const aimRef = useRef<number | null>(null);
  const sending = useRef(false);
  const sendRef = useRef(send);
  sendRef.current = send;
  const stationRef = useRef(stationHz);
  stationRef.current = stationHz;

  const step = async (direction: -1 | 1, stepHz: number) => {
    const from = aimRef.current ?? stationRef.current;
    if (from === undefined) return;
    const next = computeSteppedFrequency(from, direction, stepHz, false);
    if (next === null) return;
    aimRef.current = next;
    setAim(next);
    if (sending.current) return;
    sending.current = true;
    let sent: number | null = null;
    while (aimRef.current !== null && aimRef.current !== sent) {
      sent = aimRef.current;
      await sendRef.current(sent);
    }
    sending.current = false;
    aimRef.current = null;
    setAim(null);
  };
  return { aim, step };
}

/** A tap steps once; holding repeats, then speeds up. */
function HoldButton(props: { label: string; text: string; disabled: boolean; onStep: (fast: boolean) => void }) {
  const timer = useRef<number | undefined>(undefined);
  const stepRef = useRef(props.onStep);
  stepRef.current = props.onStep;
  const stop = () => window.clearTimeout(timer.current);
  useEffect(() => stop, []);
  useEffect(() => {
    if (props.disabled) stop();
  }, [props.disabled]);
  const repeat = (n: number) => {
    stepRef.current(n > HOLD_FAST_AFTER);
    timer.current = window.setTimeout(() => repeat(n + 1), HOLD_EVERY_MS);
  };
  return (
    <button
      type="button"
      className="f-btn f-step"
      aria-label={props.label}
      disabled={props.disabled}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        stepRef.current(false);
        stop();
        timer.current = window.setTimeout(() => repeat(1), HOLD_DELAY_MS);
      }}
      onPointerUp={stop}
      onPointerLeave={stop}
      onPointerCancel={stop}
      onContextMenu={(e) => e.preventDefault()}
      // A keyboard click has no pointer events.
      onClick={(e) => {
        if (e.detail === 0) stepRef.current(false);
      }}
    >
      {props.text}
    </button>
  );
}

function Slider(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  text: string;
  disabled: boolean;
  onChange: (value: number) => void;
}) {
  // Follows the finger until the server reports a value.
  const [draft, setDraft] = useState<number | null>(null);
  useEffect(() => setDraft(null), [props.value]);
  return (
    <label className="f-slider">
      <span>{props.label}</span>
      <input
        type="range"
        min={props.min}
        max={props.max}
        step={props.step}
        value={draft ?? props.value}
        disabled={props.disabled}
        onChange={(e) => {
          setDraft(Number(e.target.value));
          props.onChange(Number(e.target.value));
        }}
      />
      <span className="mono">{props.text}</span>
    </label>
  );
}

interface Props extends FieldShellProps {
  release: ReactNode;
  recording: boolean;
  canRecord: boolean;
  onRecordToggle: () => void;
}

export default function FieldTune(props: Props) {
  const { engineState, connState, tuner, stepHz, audio } = props;
  const connected = connState === "connected";
  const running = connected && Boolean(engineState?.running);
  const locked = tuner.locked;
  const tunable = connected && engineState !== null && !locked;
  const offset = engineState?.vfos.find((v) => v.name === engineState.selectedVfo)?.offset ?? 0;
  const stationHz = engineState ? engineState.centerFreq + offset : undefined;
  const { aim, step } = useStepper(stationHz, props.onTune);
  // While a decoder has the receiver, the readout says what it is on.
  const shownHz =
    tuner.owner === "decoder" && tuner.module
      ? (frequencyOf(engineState, tuner.module) ?? stationHz)
      : (aim ?? stationHz);
  const mode = engineState?.radio.mode?.toUpperCase();

  const [entry, setEntry] = useState<string | null>(null);
  useEffect(() => {
    if (!tunable) setEntry(null);
  }, [tunable]);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const hz = parseFreqInputHz(entry ?? "");
    if (hz === null) return;
    setEntry(null);
    void props.onTune(hz);
  };

  const controls: HardwareControlSchema[] = engineState?.hardwareSchema?.controls ?? [];
  const agc = controls.find((c) => c.key === "agc");
  const gain = controls.find((c) => c.key !== "agc" && /gain/i.test(c.key));
  const agcOn = agc?.value === true;
  const gainValue = typeof gain?.value === "number" ? gain.value : null;
  const squelchOn = Boolean(engineState?.radio.squelchEnabled);
  const squelch = engineState?.radio.squelchLevel ?? -60;

  const [bookmarks, setBookmarks] = useState(() => loadBookmarks());
  useEffect(() => {
    const reload = () => setBookmarks(loadBookmarks());
    window.addEventListener(BOOKMARKS_CHANGED, reload);
    return () => window.removeEventListener(BOOKMARKS_CHANGED, reload);
  }, []);
  const presets = [
    ...DEFAULT_BOOKMARKS.map((b) => ({ ...b, label: tr(`bookmark.${b.id}` as Key) })),
    ...bookmarks,
  ];

  return (
    <>
      {props.release}
      <div className="f-col">
        <section className="f-card f-hero">
          <div className="f-row">
            {entry === null ? (
              <button
                type="button"
                className="f-freq mono"
                disabled={!tunable}
                aria-label={tr("vfo.frequency")}
                onClick={() => setEntry(shownHz === undefined ? "" : formatHeroMhz(shownHz))}
              >
                {shownHz === undefined ? "—" : formatHeroMhz(shownHz)}
                <span className="f-unit">MHz</span>
                {locked && <span aria-hidden="true"> 🔒</span>}
              </button>
            ) : (
              <form className="f-entry" onSubmit={submit}>
                <input
                  className="mono"
                  type="text"
                  inputMode="decimal"
                  autoFocus
                  value={entry}
                  onFocus={(e) => e.target.select()}
                  onChange={(e) => setEntry(e.target.value)}
                  onBlur={() => setEntry(null)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") setEntry(null);
                  }}
                  aria-label={tr("vfo.frequency")}
                />
                {/* Phone keypads have no Enter. Pressing must not blur the field first. */}
                <button type="submit" className="f-btn f-btn-primary f-square" onPointerDown={(e) => e.preventDefault()} aria-label={tr("field.tuneTo")}>
                  ✓
                </button>
              </form>
            )}
            {mode && tuner.owner === "radio" && <span className="f-pill f-pill-ok">{mode}</span>}
          </div>
          <SMeter smtr={props.smtr} squelchEnabled={squelchOn} squelchLevelDb={squelch} />
          {(agcOn || gainValue !== null) && (
            <div className="f-gain mono">
              {tr("vfo.rfGain")} <strong>{agcOn ? "AGC" : `${gainValue} ${gain?.unit ?? "dB"}`}</strong>
            </div>
          )}
        </section>
        <div className="f-spectrum">{props.spectrum}</div>
      </div>

      <div className="f-col">
        <div className="f-tune">
          <button
            type="button"
            className={`f-btn${props.seekDirection === -1 ? " f-btn-active" : ""}`}
            disabled={!running || locked}
            onClick={() => props.onSeek(-1)}
            aria-label={tr("vfo.seekPrev")}
          >
            ⏮
          </button>
          <HoldButton
            label={tr("vfo.decrease", { step: formatStepLabel(stepHz) })}
            text="−"
            disabled={!tunable}
            onStep={(fast) => void step(-1, fast ? stepHz * 10 : stepHz)}
          />
          <select
            className="f-select mono"
            value={stepHz}
            onChange={(e) => props.onStepChange(Number(e.target.value))}
            aria-label={tr("vfo.step")}
          >
            {TUNING_STEP_OPTIONS.map((opt) => (
              <option key={opt.hz} value={opt.hz}>
                {opt.label}
              </option>
            ))}
          </select>
          <HoldButton
            label={tr("vfo.increase", { step: formatStepLabel(stepHz) })}
            text="+"
            disabled={!tunable}
            onStep={(fast) => void step(1, fast ? stepHz * 10 : stepHz)}
          />
          <button
            type="button"
            className={`f-btn${props.seekDirection === 1 ? " f-btn-active" : ""}`}
            disabled={!running || locked}
            onClick={() => props.onSeek(1)}
            aria-label={tr("vfo.seekNext")}
          >
            ⏭
          </button>
        </div>

        <div className="f-modes" role="group" aria-label={tr("vfo.mode")}>
          {MODES.map((m) => (
            <button
              key={m}
              type="button"
              className={`f-btn mono${mode === m ? " f-btn-active" : ""}`}
              aria-pressed={mode === m}
              disabled={!tunable}
              onClick={() => props.onSetMode(m)}
            >
              {m}
            </button>
          ))}
        </div>

        <div className="f-quick">
          <button
            type="button"
            className={`f-btn${audio.enabled && !audio.muted ? " f-btn-active" : ""}`}
            aria-pressed={audio.enabled && !audio.muted}
            disabled={!connected || locked}
            onClick={() => (audio.enabled && audio.muted ? audio.setMuted(false) : props.onToggleAudio(!audio.enabled))}
          >
            {tr(audio.enabled && audio.muted ? "vfo.muted" : "field.audio")}
          </button>
          <button
            type="button"
            className={`f-btn${squelchOn ? " f-btn-active" : ""}`}
            aria-pressed={squelchOn}
            disabled={!tunable}
            onClick={() => props.onSetSquelch(!squelchOn, squelch)}
          >
            {squelchOn ? `SQL ${squelch.toFixed(0)}` : "SQL"}
          </button>
          {agc && (
            <button
              type="button"
              className={`f-btn${agcOn ? " f-btn-active" : ""}`}
              aria-pressed={agcOn}
              disabled={!tunable || agc.disabled}
              onClick={() => props.onSetAgc(!agcOn)}
            >
              AGC
            </button>
          )}
          <button
            type="button"
            className={`f-btn f-btn-rec${props.recording ? " f-btn-rec-on" : ""}`}
            aria-pressed={props.recording}
            disabled={!props.canRecord}
            onClick={props.onRecordToggle}
          >
            {props.recording ? tr("field.stopRec") : "● IQ"}
          </button>
        </div>

        <section className="f-card f-sliders">
          {gain && gainValue !== null && (
            <Slider
              label={tr("vfo.rfGain")}
              value={gainValue}
              min={gain.min ?? 0}
              max={gain.max ?? 50}
              step={gain.step ?? 1}
              text={`${gainValue} ${gain.unit ?? "dB"}`}
              disabled={!tunable || agcOn || Boolean(gain.disabled)}
              onChange={(v) => props.onSetGain(gain.key, v)}
            />
          )}
          <Slider
            label={tr("vfo.squelch")}
            value={squelch}
            min={-120}
            max={0}
            step={1}
            text={`${squelch.toFixed(0)} dBFS`}
            disabled={!tunable || !squelchOn}
            onChange={(v) => props.onSetSquelch(squelchOn, v)}
          />
          <Slider
            label={tr("vfo.volume")}
            value={audio.volume}
            min={0}
            max={1}
            step={0.05}
            text={`${Math.round(audio.volume * 100)}%`}
            disabled={!audio.enabled}
            onChange={audio.setVolume}
          />
        </section>

        <div className="f-presets" role="group" aria-label={tr("bookmarks.presets")}>
          {presets.map((p) => (
            <button
              key={p.id}
              type="button"
              className={`f-preset${stationHz !== undefined && Math.abs(stationHz - p.freqHz) < 50 && mode === p.mode ? " f-preset-active" : ""}`}
              disabled={!tunable}
              onClick={() => void props.onTune(p.freqHz, p.mode)}
            >
              <span className="f-preset-name">{p.label}</span>
              <span className="mono">
                {formatFreqShortMhz(p.freqHz)} · {p.mode}
              </span>
            </button>
          ))}
        </div>
      </div>
    </>
  );
}
