import { useEffect, useRef, useState, type ReactNode } from "react";
import type { BridgeRemoteState, ConnectionState, DemodMode, LoraModulation, SMTR } from "../../bridge/types";
import { recordingFailure, formatDuration } from "../../lib/field";
import { tr } from "../../lib/i18n";
import type { TunerOwnership } from "../../lib/activity";
import type { Qth } from "../../lib/qth";
import type { SatelliteReport } from "../../lib/satellite";
import type { History } from "../../lib/tracks";
import type { UseAudioPlayerResult } from "../../hooks/useAudioPlayer";
import LevelSwitcher from "../LevelSwitcher";
import FieldDecode from "./FieldDecode";
import FieldMap from "./FieldMap";
import FieldTune from "./FieldTune";
import { frequencyOf, moduleName } from "./names";
import "./field.css";

export type FieldTab = "tune" | "decode" | "map";

export interface FieldShellProps {
  tab: FieldTab;
  onTab: (tab: FieldTab) => void;
  engineState: BridgeRemoteState | null;
  connState: ConnectionState;
  offline: boolean;
  errorStrip: ReactNode;
  /** Set while connecting or reconnecting. */
  waitLabel: string | null;
  connectionForm: ReactNode;
  onCancelConnect: () => void;
  bytesPerSec: number;
  pingRttMs: number | null;
  thinStream: boolean;
  recovering: boolean;
  simulated: boolean;
  replay: boolean;
  losing: boolean;
  tuner: TunerOwnership;
  /** A change of activity is under way. */
  busy: boolean;
  /** Where releasing the receiver goes back to. */
  radioHz: number | null;
  audioPaused: boolean;
  spectrum: ReactNode;
  imagery: ReactNode;
  smtr: SMTR | null;
  history: History;
  qth: Qth | null;
  nowMs: number;
  stepHz: number;
  onStepChange: (hz: number) => void;
  seekDirection: -1 | 1 | null;
  onSeek: (direction: -1 | 1) => void;
  onTune: (stationHz: number, mode?: DemodMode) => Promise<void>;
  onSetMode: (mode: DemodMode) => void;
  onSetSquelch: (enabled: boolean, levelDb: number) => void;
  onSetGain: (key: string, gainDb: number) => void;
  onSetAgc: (on: boolean) => void;
  audio: UseAudioPlayerResult;
  onToggleAudio: (enabled: boolean) => void;
  onRecord: (start: boolean) => Promise<void>;
  onError: (message: string) => void;
  onStartSource: () => void;
  onStopSource: () => void;
  onStopSweep: () => void;
  onRelease: () => void;
  onDecoder: (module: string) => void;
  onSetLora: (instance: string, modulation: LoraModulation, freqHz: number) => void;
  fetchPasses: (qth: Qth) => Promise<SatelliteReport>;
  onOpenSettings: () => void;
}

const ICONS: Record<FieldTab, ReactNode> = {
  tune: (
    <>
      <circle cx="12" cy="12" r="2" />
      <path d="M16.24 7.76a6 6 0 0 1 0 8.49m-8.48-.01a6 6 0 0 1 0-8.49m11.31-2.82a10 10 0 0 1 0 14.14m-14.14 0a10 10 0 0 1 0-14.14" />
    </>
  ),
  decode: <polyline points="22 12 18 12 15 21 9 3 6 12 2 12" />,
  map: (
    <>
      <polygon points="1 6 1 22 8 18 16 22 23 18 23 2 16 6 8 2 1 6" />
      <line x1="8" y1="2" x2="8" y2="18" />
      <line x1="16" y1="6" x2="16" y2="22" />
    </>
  ),
};

const TABS: readonly FieldTab[] = ["tune", "decode", "map"];

/** Phone and handheld layout: one thing per tab, every target at least 48 px. */
export default function FieldShell(props: FieldShellProps) {
  const { tab, onTab, engineState, connState, offline, tuner } = props;
  const connected = connState === "connected";
  const running = connected && Boolean(engineState?.running);
  const recording = Boolean(engineState?.sigmf?.active);
  const [recBusy, setRecBusy] = useState(false);
  const canRecord = connected && !recBusy && (recording || (running && tuner.owner !== "sweep"));
  const record = () => {
    setRecBusy(true);
    void props.onRecord(!recording).finally(() => setRecBusy(false));
  };

  // A recording that ended on its own says why.
  const wasRecording = useRef(false);
  const lastRecording = engineState?.live?.lastSigmfRecording;
  useEffect(() => {
    const reason = recordingFailure(wasRecording.current, recording, lastRecording);
    wasRecording.current = recording;
    if (reason) props.onError(`REC IQ: ${reason}`);
    // Only the recording stopping matters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recording]);

  const owned = tuner.module;
  const ownedHz = owned ? frequencyOf(engineState, owned) : undefined;
  const chip = !connected
    ? { text: tr("field.offline"), kind: "danger" }
    : tuner.owner === "sweep"
      ? { text: tr("app.sweeping"), kind: "warn" }
      : owned
        ? { text: `● ${moduleName(owned)}`, kind: "lock" }
        : running
          ? { text: tr("tab.radio"), kind: "ok" }
          : { text: tr("field.stopped"), kind: "warn" };

  const link = connected
    ? `${Math.round(props.bytesPerSec / 1024)} KB/s · ${props.pingRttMs ?? "—"} ms`
    : (props.waitLabel ?? tr("field.offline"));

  const iq = engineState?.live?.sigmfRecording;
  const badges: { text: string; kind: string }[] = [];
  if (props.simulated) badges.push({ text: tr("app.simulated"), kind: "warn" });
  if (connected && props.replay) badges.push({ text: tr("app.recording"), kind: "warn" });
  if (connected && props.recovering) badges.push({ text: tr("conn.reconnecting"), kind: "warn" });
  if (connected && recording) {
    const lost = iq?.droppedBlocks ? ` · ${iq.droppedBlocks} ${tr("field.drops")}` : "";
    badges.push({ text: `● REC IQ${iq ? ` ${formatDuration(iq.durationSec)}` : ""}${lost}`, kind: "danger" });
  }
  if (connected && engineState?.recorder?.active) badges.push({ text: "REC", kind: "danger" });
  if (connected && props.losing) badges.push({ text: tr("view.dropping"), kind: "warn" });

  const release =
    tuner.owner === "radio" ? null : (
      <div className="f-owner" role="status">
        <div>
          <strong>
            {tuner.owner === "sweep" ? tr("app.sweeping") : `● ${moduleName(owned as string)}`} 🔒
          </strong>
          <span className="mono">
            {engineState ? `${((ownedHz ?? engineState.centerFreq) / 1e6).toFixed(3)} MHz` : ""}
            {props.audioPaused ? ` · ${tr("field.audioPaused")}` : ""}
          </span>
        </div>
        <button
          type="button"
          className="f-btn f-btn-primary"
          disabled={props.busy}
          onClick={tuner.owner === "sweep" ? props.onStopSweep : props.onRelease}
        >
          {tr("field.stopTo", {
            to: tuner.owner !== "sweep" && props.radioHz ? (props.radioHz / 1e6).toFixed(3) : tr("tab.radio"),
          })}
        </button>
      </div>
    );

  const navButton = (id: FieldTab) => (
    <button
      key={id}
      type="button"
      className="f-nav-btn"
      aria-current={tab === id ? "page" : undefined}
      onClick={() => onTab(id)}
    >
      <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
        {ICONS[id]}
      </svg>
      <span>{tr(`field.${id}`)}</span>
    </button>
  );

  const recLabel = recording ? tr("field.stopRec") : "REC IQ";

  return (
    <div className="f-shell">
      <header className="f-top">
        <img src="./cq-mark.svg" alt="CQ" width={28} height={28} />
        <span className="f-link mono" aria-live="polite">
          <span className={`f-dot${connected ? "" : " f-dot-off"}`} />
          <span className="f-link-text">{link}</span>
        </span>
        {props.thinStream && connected && <span className="f-pill f-pill-ok f-wide">THIN</span>}
        <span className={`f-pill f-pill-${chip.kind}`} role="status">
          {chip.text}
        </span>
        {badges.length > 0 && (
          <div className="f-badges">
            {badges.map((b) => (
              <span key={b.kind + b.text.slice(0, 6)} className={`f-pill f-pill-${b.kind} mono`} role="status">
                {b.text}
              </span>
            ))}
          </div>
        )}
        <span className="f-grow" />
        {connected && (
          <button
            type="button"
            className={`f-btn f-square${engineState?.running || props.recovering ? "" : " f-btn-primary"}`}
            onClick={engineState?.running || props.recovering ? props.onStopSource : props.onStartSource}
            aria-label={tr(engineState?.running || props.recovering ? "app.stopRadio" : "app.startRadio")}
          >
            {engineState?.running || props.recovering ? "■" : "▶"}
          </button>
        )}
        <button
          type="button"
          className="f-btn f-square"
          onClick={props.onOpenSettings}
          aria-label={tr("settings.title")}
          title={tr("settings.title")}
        >
          ⚙
        </button>
        <LevelSwitcher />
      </header>
      {props.errorStrip}

      <div className="f-body">
        <nav className="f-rail" aria-label={tr("tab.nav")}>
          {TABS.map(navButton)}
          <span className="f-grow" />
          <button
            type="button"
            className={`f-nav-btn f-nav-rec${recording ? " f-nav-rec-on" : ""}`}
            aria-pressed={recording}
            disabled={!canRecord}
            onClick={record}
          >
            <span aria-hidden="true">●</span>
            <span>{recLabel}</span>
          </button>
          <button type="button" className="f-nav-btn" onClick={props.onOpenSettings}>
            <span aria-hidden="true">⚙</span>
            <span>{tr("settings.title")}</span>
          </button>
        </nav>

        <main className={`f-main f-main-${tab}`}>
          {offline || props.waitLabel ? (
            <section className="f-offline">
              <div className="f-row">
                <strong>{tr("app.notConnected")}</strong>
                {props.waitLabel && <span className="f-pill f-pill-warn">{props.waitLabel}</span>}
              </div>
              {props.connectionForm}
              {props.waitLabel && (
                <button type="button" className="f-btn" onClick={props.onCancelConnect}>
                  {tr("app.cancel")}
                </button>
              )}
            </section>
          ) : tab === "tune" ? (
            <FieldTune {...props} release={release} recording={recording} canRecord={canRecord} onRecordToggle={record} />
          ) : tab === "decode" ? (
            <FieldDecode {...props} release={release} />
          ) : (
            <FieldMap {...props} />
          )}
        </main>
      </div>

      <nav className="f-bottom" aria-label={tr("tab.nav")}>
        {TABS.map(navButton)}
      </nav>
    </div>
  );
}
