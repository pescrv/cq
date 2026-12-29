import { useEffect, useState, type FormEvent } from "react";
import type {
  BridgeRemoteState,
  DemodMode,
  RecordingFile,
  SMTR,
  SweepStatus,
  WatchedWindow,
} from "../../bridge/types";
import type { CqBridgeClient } from "../../bridge/client";
import {
  DEFAULT_BOOKMARKS,
  SUPPORTED_DEMOD_MODES,
  addBookmark,
  formatFreqShortMhz,
  loadBookmarks,
  parseFreqInputHz,
  removeBookmark,
  renameBookmark,
  saveBookmarks,
  type BookmarkEntry,
} from "../../lib/bookmarks";
import {
  DEEMPHASIS_OPTIONS,
  FFT_DB_MAX_LIMIT,
  FFT_DB_MIN_LIMIT,
  FFT_RATE_OPTIONS,
  FFT_SIZE_OPTIONS,
  FFT_WINDOW_OPTIONS,
  SAMPLE_RATE_OPTIONS,
  bandwidthRangeForMode,
  clampBandwidthForMode,
  clampFftRange,
  clampReplaySeconds,
  formatBandwidthLabel,
  formatBytes,
  nextVfoName,
  validateSweepRange,
  validateWindowWatch,
  type DeemphasisUs,
  type DockTab,
  type FftWindowName,
} from "../../lib/inspector";
import { computeSteppedFrequency } from "../../lib/keyboard";
import { DEFAULT_TUNING_STEP_HZ, TUNING_STEP_OPTIONS, formatStepLabel } from "../../lib/tuningSteps";
import { tr, type Key } from "../../lib/i18n";
import SMeter from "../SMeter";

const DOCK_TAB_KEY = "cq-studio.fullDockTab.v1";
const MODES: readonly DemodMode[] = ["NFM", "WFM", "AM", "SAM", "USB", "LSB", "CW"];

function loadDockTab(): DockTab {
  try {
    const v = window.localStorage.getItem(DOCK_TAB_KEY);
    if (v === "radio" || v === "memory" || v === "system") return v;
  } catch {
    // Restricted storage.
  }
  return "radio";
}

function saveDockTab(tab: DockTab): void {
  try {
    window.localStorage.setItem(DOCK_TAB_KEY, tab);
  } catch {
    // Restricted storage.
  }
}

export interface InspectorDockProps {
  client: CqBridgeClient | null;
  connected: boolean;
  engineState: BridgeRemoteState | null;
  dialHz: number | undefined;
  smtr: SMTR | null;
  running: boolean;
  audioEnabled: boolean;
  audioMuted: boolean;
  audioVolume: number;
  stepHz: number;
  seekDirection: -1 | 1 | null;
  onStepChange: (stepHz: number) => void;
  onSeek: (dir: -1 | 1) => void;
  onTune: (hz: number) => void;
  onSetMode: (mode: DemodMode) => void;
  onSetSquelch: (enabled: boolean, levelDb: number) => void;
  onSetGain: (key: string, value: number) => void;
  onToggleAudio: (enabled: boolean) => void;
  onToggleMute: (muted: boolean) => void;
  onSetVolume: (volume: number) => void;
  onSelectBookmark: (entry: BookmarkEntry) => void;
  onRefreshState: () => Promise<void>;
  onError: (message: string | null) => void;
  sfftBinCount?: number;
}

const presetLabel = (entry: BookmarkEntry) => tr(`bookmark.${entry.id}` as Key);

/** 300 px right Inspector Dock for the Full desktop level (Radio / Memory / System). */
export default function InspectorDock({
  client,
  connected,
  engineState,
  dialHz,
  smtr,
  running,
  audioEnabled,
  audioMuted,
  audioVolume,
  stepHz,
  seekDirection,
  onStepChange,
  onSeek,
  onTune,
  onSetMode,
  onSetSquelch,
  onSetGain,
  onToggleAudio,
  onToggleMute,
  onSetVolume,
  onSelectBookmark,
  onRefreshState,
  onError,
  sfftBinCount,
}: InspectorDockProps) {
  const [tab, setTab] = useState<DockTab>(loadDockTab);
  const [localError, setLocalError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Memory: bookmarks
  const [bookmarks, setBookmarks] = useState<BookmarkEntry[]>(() => loadBookmarks());
  const [bmFormOpen, setBmFormOpen] = useState(false);
  const [bmLabel, setBmLabel] = useState("");
  const [bmFreq, setBmFreq] = useState("");
  const [bmMode, setBmMode] = useState<DemodMode>("NFM");
  const [editingBmId, setEditingBmId] = useState<string | null>(null);
  const [editingBmLabel, setEditingBmLabel] = useState("");

  // Memory: sweep & window watch
  const [sweepStartMhz, setSweepStartMhz] = useState("88.0");
  const [sweepEndMhz, setSweepEndMhz] = useState("108.0");
  const [sweepDwellMs, setSweepDwellMs] = useState("1000");
  const [sweepStatus, setSweepStatus] = useState<SweepStatus | null>(null);
  const [watchCenterMhz, setWatchCenterMhz] = useState("145.5");
  const [watchedWindow, setWatchedWindow] = useState<WatchedWindow | null>(null);

  // System: FFT & range
  const [fftSize, setFftSize] = useState<number>(2048);
  const [fftWindow, setFftWindow] = useState<FftWindowName>("blackman");
  const [fftRate, setFftRate] = useState<number>(20);
  const [fftMin, setFftMin] = useState<number>(-120);
  const [fftMax, setFftMax] = useState<number>(-20);

  // System: replay & recordings
  const [replaySeconds, setReplaySeconds] = useState<number>(30);
  const [recordings, setRecordings] = useState<RecordingFile[]>([]);
  const [recordingsDir, setRecordingsDir] = useState<string>("");
  const [lastSaved, setLastSaved] = useState<string | null>(null);

  useEffect(() => {
    saveBookmarks(bookmarks);
  }, [bookmarks]);

  useEffect(() => {
    if (engineState) {
      if (Number.isFinite(engineState.fftMin)) setFftMin(Math.round(engineState.fftMin));
      if (Number.isFinite(engineState.fftMax)) setFftMax(Math.round(engineState.fftMax));
      if (engineState.replay?.seconds) setReplaySeconds(clampReplaySeconds(engineState.replay.seconds));
    }
  }, [engineState?.fftMin, engineState?.fftMax, engineState?.replay?.seconds]);

  useEffect(() => {
    if (sfftBinCount && FFT_SIZE_OPTIONS.includes(sfftBinCount)) {
      setFftSize(sfftBinCount);
    }
  }, [sfftBinCount]);

  useEffect(() => {
    if (tab === "system" && connected && client) {
      void client
        .recordingsList()
        .then((res) => {
          setRecordings(res.files);
          setRecordingsDir(res.directory);
        })
        .catch((err) => setLocalError(err instanceof Error ? err.message : String(err)));
    }
    if (tab === "memory" && connected && client) {
      void client
        .sweepStatus()
        .then(setSweepStatus)
        .catch(() => {
          // Older servers may omit sweep.status when idle.
        });
    }
  }, [tab, connected, client]);

  const selectTab = (next: DockTab) => {
    setTab(next);
    setLocalError(null);
    saveDockTab(next);
  };

  const runAction = async (fn: (c: CqBridgeClient) => Promise<unknown>, refresh = true): Promise<boolean> => {
    if (!client) return false;
    setLocalError(null);
    setBusy(true);
    try {
      await fn(client);
      if (refresh) await onRefreshState();
      return true;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setLocalError(msg);
      onError(msg);
      return false;
    } finally {
      setBusy(false);
    }
  };

  const activeMode = (engineState?.radio.mode?.toUpperCase() ?? "NFM") as DemodMode;
  const bwRange = bandwidthRangeForMode(activeMode);
  const currentBw = clampBandwidthForMode(activeMode, engineState?.radio.bandwidth ?? bwRange.defaultHz);
  const deemphasisUs = (engineState?.radio.deemphasisUs ?? 0) as DeemphasisUs;
  const squelchEnabled = Boolean(engineState?.radio.squelchEnabled);
  const squelchLevel = engineState?.radio.squelchLevel ?? -60;

  const gainControl = engineState?.hardwareSchema?.controls.find(
    (c) => /gain/i.test(c.key) || /gain/i.test(c.label),
  );
  const agcControl = engineState?.hardwareSchema?.controls.find((c) => /^agc$/i.test(c.key));
  const agcOn = Boolean(agcControl?.value);
  const gainKey = gainControl?.key ?? "gain";
  const gainMin = gainControl?.min ?? 0;
  const gainMax = gainControl?.max ?? 50;
  const gainStep = gainControl?.step ?? 1;
  const currentGain =
    typeof gainControl?.value === "number" && Number.isFinite(gainControl.value) ? gainControl.value : 30;

  const sampleRate = engineState?.sampleRate ?? 2_048_000;
  const sampleRateOptions = engineState?.hardwareSchema?.sampleRates?.length
    ? [...new Set([...SAMPLE_RATE_OPTIONS.map((o) => o.hz), ...engineState.hardwareSchema.sampleRates])]
        .filter((hz) => hz > 0)
        .sort((a, b) => a - b)
    : SAMPLE_RATE_OPTIONS.map((o) => o.hz);

  const vfos = engineState?.vfos ?? [];
  const selectedVfo = engineState?.selectedVfo ?? "";
  const sweepActive = Boolean(sweepStatus?.active || engineState?.live?.sweep?.active);
  const wavActive = Boolean(engineState?.recorder?.active);
  const sigmfActive = Boolean(engineState?.sigmf?.active);
  const replayEnabled = Boolean(engineState?.replay?.enabled);

  const handleStep = (dir: -1 | 1) => {
    if (!connected || dialHz === undefined) return;
    const next = computeSteppedFrequency(dialHz, dir, stepHz || DEFAULT_TUNING_STEP_HZ, false);
    if (next !== null) onTune(next);
  };

  const handleAddBookmark = (e: FormEvent) => {
    e.preventDefault();
    const freqHz = parseFreqInputHz(bmFreq || (dialHz !== undefined ? String(dialHz / 1_000_000) : ""));
    if (freqHz === null) {
      setLocalError(tr("bookmarks.invalidFreq"));
      return;
    }
    const res = addBookmark(bookmarks, {
      label: bmLabel || `${formatFreqShortMhz(freqHz)} ${bmMode}`,
      freqHz,
      mode: bmMode,
      category: "Saved",
    });
    if (res.error) {
      setLocalError(res.error);
      return;
    }
    setBookmarks(res.bookmarks);
    setBmLabel("");
    setBmFreq("");
    setBmFormOpen(false);
    setLocalError(null);
  };

  const handleRenameSubmit = (id: string) => {
    setBookmarks((prev) => renameBookmark(prev, id, editingBmLabel));
    setEditingBmId(null);
    setEditingBmLabel("");
  };

  const handleSweepStart = async () => {
    const check = validateSweepRange(sweepStartMhz, sweepEndMhz, sweepDwellMs);
    if (!check.ok) {
      setLocalError(check.error);
      return;
    }
    await runAction(async (c) => {
      const status = await c.sweepStart(check.request);
      setSweepStatus(status);
    });
  };

  const handleSweepStop = async () => {
    await runAction(async (c) => {
      const status = await c.stopSweep();
      setSweepStatus(status);
    });
  };

  const handleWindowWatch = async () => {
    const check = validateWindowWatch(watchCenterMhz);
    if (!check.ok) {
      setLocalError(check.error);
      return;
    }
    await runAction(async (c) => {
      const w = await c.windowWatch({ centerHz: check.centerHz });
      setWatchedWindow(w);
    });
  };

  const handleRefreshRecordings = async () => {
    await runAction(async (c) => {
      const res = await c.recordingsList();
      setRecordings(res.files);
      setRecordingsDir(res.directory);
    }, false);
  };

  const audioLabel = tr(!audioEnabled ? "vfo.audioOff" : audioMuted ? "vfo.muted" : "vfo.audioOn");

  return (
    <aside className="inspector-dock" aria-label={tr("dock.label")}>
      <div className="dock-tabs" role="tablist">
        {(["radio", "memory", "system"] as const).map((t) => (
          <button
            key={t}
            type="button"
            role="tab"
            aria-selected={tab === t}
            className={`dock-tab${tab === t ? " dock-tab-active" : ""}`}
            onClick={() => selectTab(t)}
          >
            {tr(t === "radio" ? "dock.tabRadio" : t === "memory" ? "dock.tabMemory" : "dock.tabSystem")}
          </button>
        ))}
      </div>

      {localError && (
        <div className="dock-error" role="alert">
          <span className="dock-error-text">{localError}</span>
          <button type="button" className="btn btn-xs" onClick={() => setLocalError(null)}>
            ×
          </button>
        </div>
      )}

      <div className="dock-body">
        {tab === "radio" && (
          <div className="dock-pane" role="tabpanel">
            <div className="dock-sec">
              <SMeter
                smtr={running ? smtr : null}
                squelchEnabled={squelchEnabled}
                squelchLevelDb={squelchLevel}
              />
              <div className="vfo-step-btns">
                <button
                  type="button"
                  className={`btn btn-xs${seekDirection === -1 ? " btn-primary" : ""}`}
                  disabled={!running}
                  onClick={() => onSeek(-1)}
                  title={tr("vfo.seekPrevTitle")}
                  aria-label={tr("vfo.seekPrev")}
                >
                  ⏮
                </button>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || dialHz === undefined}
                  onClick={() => handleStep(-1)}
                  aria-label={tr("vfo.decrease", { step: formatStepLabel(stepHz) })}
                >
                  −
                </button>
                <select
                  className="select-mono dock-select-grow"
                  value={stepHz}
                  onChange={(e) => onStepChange(Number(e.target.value))}
                  aria-label={tr("vfo.step")}
                >
                  {TUNING_STEP_OPTIONS.map((opt) => (
                    <option key={opt.hz} value={opt.hz}>
                      {opt.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || dialHz === undefined}
                  onClick={() => handleStep(1)}
                  aria-label={tr("vfo.increase", { step: formatStepLabel(stepHz) })}
                >
                  +
                </button>
                <button
                  type="button"
                  className={`btn btn-xs${seekDirection === 1 ? " btn-primary" : ""}`}
                  disabled={!running}
                  onClick={() => onSeek(1)}
                  title={tr("vfo.seekNextTitle")}
                  aria-label={tr("vfo.seekNext")}
                >
                  ⏭
                </button>
              </div>
              <div className="dock-mode-grid" role="group" aria-label={tr("vfo.mode")}>
                {MODES.map((m) => (
                  <button
                    key={m}
                    type="button"
                    className={`mode-btn${activeMode === m ? " mode-btn-active" : ""}`}
                    disabled={!connected}
                    aria-pressed={activeMode === m}
                    onClick={() => onSetMode(m)}
                  >
                    {m}
                  </button>
                ))}
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-row">
                <span className="dock-label">{tr("dock.bandwidth")}</span>
                <span className="mono dock-val">{formatBandwidthLabel(currentBw)}</span>
              </div>
              <input
                type="range"
                min={bwRange.min}
                max={bwRange.max}
                step={bwRange.step}
                value={currentBw}
                disabled={!connected}
                aria-label={tr("dock.bandwidth")}
                onChange={(e) => {
                  const bw = clampBandwidthForMode(activeMode, Number(e.target.value));
                  void runAction((c) => c.setRadioBandwidth(bw), true);
                }}
              />

              <div className="dock-row">
                <span className="dock-label">{tr("dock.deemphasis")}</span>
                <div className="dock-seg" role="group" aria-label={tr("dock.deemphasis")}>
                  {DEEMPHASIS_OPTIONS.map((opt) => (
                    <button
                      key={opt.value}
                      type="button"
                      className={`btn btn-xs${deemphasisUs === opt.value ? " spectrum-btn-active" : ""}`}
                      disabled={!connected}
                      aria-pressed={deemphasisUs === opt.value}
                      onClick={() => void runAction((c) => c.setDeemphasis(opt.value), true)}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-ctrl-row">
                <button
                  type="button"
                  className={`btn btn-xs dock-ctrl-btn${audioEnabled && !audioMuted ? " spectrum-btn-active" : ""}`}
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
                  aria-label={tr("vfo.volume")}
                />
                <span className="mono muted dock-ctrl-val">{Math.round(audioVolume * 100)}%</span>
              </div>

              <div className="dock-ctrl-row">
                <button
                  type="button"
                  className={`btn btn-xs dock-ctrl-btn${squelchEnabled ? " spectrum-btn-active" : ""}`}
                  aria-pressed={squelchEnabled}
                  disabled={!connected}
                  onClick={() => onSetSquelch(!squelchEnabled, squelchLevel)}
                >
                  {tr("vfo.squelch")}
                </button>
                <input
                  type="range"
                  min={-120}
                  max={0}
                  step={1}
                  value={squelchLevel}
                  disabled={!connected}
                  onChange={(e) => onSetSquelch(squelchEnabled, Number(e.target.value))}
                  aria-label={tr("vfo.squelchLevel")}
                />
                <span className="mono muted dock-ctrl-val">{squelchLevel.toFixed(0)}</span>
              </div>

              <div className="dock-ctrl-row">
                <button
                  type="button"
                  className={`btn btn-xs dock-ctrl-btn${agcOn ? " spectrum-btn-active" : ""}`}
                  aria-pressed={agcOn}
                  disabled={!connected}
                  onClick={() =>
                    void runAction((c) => c.setSourceParam("agc", !agcOn, engineState?.selectedSource), true)
                  }
                >
                  {tr("dock.agc")}
                </button>
                <input
                  type="range"
                  min={gainMin}
                  max={gainMax}
                  step={gainStep}
                  value={currentGain}
                  disabled={!connected || agcOn}
                  onChange={(e) => onSetGain(gainKey, Number(e.target.value))}
                  aria-label={tr("vfo.rfGainControl")}
                />
                <span className="mono muted dock-ctrl-val">
                  {currentGain.toFixed(0)} {gainControl?.unit ?? "dB"}
                </span>
              </div>

              <div className="dock-row">
                <span className="dock-label">{tr("dock.sampleRate")}</span>
                <select
                  className="select-mono"
                  aria-label={tr("dock.sampleRate")}
                  disabled={!connected}
                  value={sampleRate}
                  onChange={(e) =>
                    void runAction(
                      (c) => c.setSourceParam("sampleRate", Number(e.target.value), engineState?.selectedSource),
                      true,
                    )
                  }
                >
                  {sampleRateOptions.map((hz) => (
                    <option key={hz} value={hz}>
                      {(hz / 1_000_000).toFixed(3)} MSPS
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.vfos")}</span>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || busy}
                  onClick={() => {
                    const name = nextVfoName(vfos);
                    void runAction((c) => c.vfoCreate(name, { offset: 0, mode: activeMode }), true);
                  }}
                >
                  {tr("dock.addVfo")}
                </button>
              </div>
              <div className="dock-vfo-list">
                {vfos.map((vfo) => {
                  const isSel = vfo.name === selectedVfo;
                  const freqMhz =
                    engineState !== null ? ((engineState.centerFreq + vfo.offset) / 1_000_000).toFixed(3) : "—";
                  return (
                    <div key={vfo.name} className={`dock-vfo-item${isSel ? " dock-vfo-active" : ""}`}>
                      <button
                        type="button"
                        className="dock-vfo-select"
                        disabled={!connected}
                        onClick={() => void runAction((c) => c.vfoSelect(vfo.name), true)}
                      >
                        <span className={`dock-vfo-dot${isSel ? " dock-vfo-dot-sel" : ""}`} />
                        <span className="dock-vfo-name">{vfo.name}</span>
                        <span className="mono muted">{freqMhz}</span>
                      </button>
                      <input
                        className="dock-vfo-offset mono"
                        type="number"
                        step={1000}
                        aria-label={`${vfo.name} ${tr("dock.offset")}`}
                        value={Math.round(vfo.offset)}
                        disabled={!connected}
                        onChange={(e) => {
                          const offset = Number(e.target.value);
                          if (Number.isFinite(offset)) {
                            void runAction((c) => c.setVfoOffset(offset, vfo.name), true);
                          }
                        }}
                      />
                      {vfos.length > 1 && (
                        <button
                          type="button"
                          className="btn btn-xs dock-vfo-del"
                          disabled={!connected || busy}
                          aria-label={tr("dock.removeVfo", { name: vfo.name })}
                          onClick={() => void runAction((c) => c.vfoRemove(vfo.name), true)}
                        >
                          ×
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          </div>
        )}

        {tab === "memory" && (
          <div className="dock-pane" role="tabpanel">
            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.presets")}</span>
              </div>
              <div className="dock-preset-grid">
                {DEFAULT_BOOKMARKS.map((entry) => (
                  <button
                    key={entry.id}
                    type="button"
                    className="dock-preset-card"
                    disabled={!connected}
                    onClick={() => onSelectBookmark(entry)}
                  >
                    <span className="dock-preset-t">{presetLabel(entry)}</span>
                    <span className="mono muted dock-preset-s">
                      {formatFreqShortMhz(entry.freqHz)} {entry.mode}
                    </span>
                  </button>
                ))}
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.saved")}</span>
                <button
                  type="button"
                  className="btn btn-xs"
                  onClick={() => {
                    if (!bmFormOpen && dialHz !== undefined) setBmFreq((dialHz / 1_000_000).toFixed(6));
                    setBmMode(activeMode);
                    setBmFormOpen((o) => !o);
                  }}
                >
                  {bmFormOpen ? tr("app.cancel") : tr("bookmarks.save")}
                </button>
              </div>
              {bmFormOpen && (
                <form className="dock-bm-form" onSubmit={handleAddBookmark}>
                  <input
                    className="url-input"
                    type="text"
                    placeholder={tr("bookmarks.name")}
                    value={bmLabel}
                    maxLength={64}
                    onChange={(e) => setBmLabel(e.target.value)}
                    aria-label={tr("bookmarks.nameLabel")}
                  />
                  <div className="dock-row-gap">
                    <input
                      className="url-input mono"
                      type="text"
                      placeholder="MHz"
                      value={bmFreq}
                      onChange={(e) => setBmFreq(e.target.value)}
                      aria-label={tr("bookmarks.freqLabel")}
                    />
                    <select
                      className="select-mono"
                      value={bmMode}
                      onChange={(e) => setBmMode(e.target.value as DemodMode)}
                      aria-label={tr("bookmarks.mode")}
                    >
                      {SUPPORTED_DEMOD_MODES.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))}
                    </select>
                    <button type="submit" className="btn btn-primary btn-xs">
                      {tr("dock.save")}
                    </button>
                  </div>
                </form>
              )}
              <div className="dock-list">
                {bookmarks.map((entry) => (
                  <div key={entry.id} className="dock-bm-item">
                    {editingBmId === entry.id ? (
                      <form
                        className="dock-row-gap"
                        onSubmit={(e) => {
                          e.preventDefault();
                          handleRenameSubmit(entry.id);
                        }}
                      >
                        <input
                          className="url-input"
                          type="text"
                          value={editingBmLabel}
                          maxLength={64}
                          autoFocus
                          onChange={(e) => setEditingBmLabel(e.target.value)}
                          aria-label={tr("dock.rename")}
                        />
                        <button type="submit" className="btn btn-primary btn-xs">
                          {tr("dock.save")}
                        </button>
                      </form>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="dock-bm-tune"
                          disabled={!connected}
                          onClick={() => onSelectBookmark(entry)}
                        >
                          <span className="dock-bm-name">{entry.label}</span>
                          <span className="mono muted">
                            {formatFreqShortMhz(entry.freqHz)} {entry.mode}
                          </span>
                        </button>
                        <button
                          type="button"
                          className="btn btn-xs"
                          aria-label={`${tr("dock.rename")} ${entry.label}`}
                          title={tr("dock.rename")}
                          onClick={() => {
                            setEditingBmId(entry.id);
                            setEditingBmLabel(entry.label);
                          }}
                        >
                          ✎
                        </button>
                        <button
                          type="button"
                          className="btn btn-xs"
                          aria-label={tr("bookmarks.removeNamed", { name: entry.label })}
                          onClick={() => setBookmarks((prev) => removeBookmark(prev, entry.id))}
                        >
                          ×
                        </button>
                      </>
                    )}
                  </div>
                ))}
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.sweep")}</span>
                <span className={`dock-pill${sweepActive ? " dock-pill-warn" : ""}`}>
                  {sweepActive ? tr("dock.sweepActive") : tr("dock.sweepIdle")}
                </span>
              </div>
              <div className="dock-grid-3">
                <label className="dock-field">
                  <span>{tr("dock.sweepStart")}</span>
                  <input
                    className="url-input mono"
                    type="text"
                    value={sweepStartMhz}
                    onChange={(e) => setSweepStartMhz(e.target.value)}
                  />
                </label>
                <label className="dock-field">
                  <span>{tr("dock.sweepEnd")}</span>
                  <input
                    className="url-input mono"
                    type="text"
                    value={sweepEndMhz}
                    onChange={(e) => setSweepEndMhz(e.target.value)}
                  />
                </label>
                <label className="dock-field">
                  <span>{tr("dock.sweepDwell")}</span>
                  <input
                    className="url-input mono"
                    type="text"
                    value={sweepDwellMs}
                    onChange={(e) => setSweepDwellMs(e.target.value)}
                  />
                </label>
              </div>
              <div className="dock-row-gap">
                {sweepActive ? (
                  <button
                    type="button"
                    className="btn btn-xs dock-btn-danger"
                    disabled={!connected || busy}
                    onClick={() => void handleSweepStop()}
                  >
                    {tr("dock.sweepStop")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn btn-primary btn-xs"
                    disabled={!connected || busy}
                    onClick={() => void handleSweepStart()}
                  >
                    {tr("dock.sweepRun")}
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || busy}
                  onClick={() =>
                    void runAction(async (c) => {
                      const s = await c.sweepStatus();
                      setSweepStatus(s);
                    }, false)
                  }
                >
                  {tr("dock.sweepRefresh")}
                </button>
              </div>
              {sweepStatus?.active && sweepStatus.centerHz !== undefined && (
                <div className="mono muted dock-meta">
                  {(sweepStatus.centerHz / 1_000_000).toFixed(3)} MHz · #{sweepStatus.hops ?? 0}
                </div>
              )}
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.windowWatch")}</span>
              </div>
              <div className="dock-row-gap">
                <input
                  className="url-input mono"
                  type="text"
                  value={watchCenterMhz}
                  aria-label={tr("dock.watchCenter")}
                  placeholder={tr("dock.watchCenter")}
                  onChange={(e) => setWatchCenterMhz(e.target.value)}
                />
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || busy}
                  onClick={() => void handleWindowWatch()}
                >
                  {tr("dock.watchBtn")}
                </button>
              </div>
              {watchedWindow && (
                <div className="mono muted dock-meta">
                  {(watchedWindow.loHz / 1_000_000).toFixed(3)}–{(watchedWindow.hiHz / 1_000_000).toFixed(3)} MHz
                </div>
              )}
            </div>
          </div>
        )}

        {tab === "system" && (
          <div className="dock-pane" role="tabpanel">
            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.source")}</span>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || busy}
                  onClick={() =>
                    void runAction((c) => c.refreshDevices(engineState?.selectedSource), true)
                  }
                >
                  {tr("dock.refresh")}
                </button>
              </div>
              <select
                className="select-mono"
                aria-label={tr("dock.source")}
                disabled={!connected || busy}
                value={engineState?.selectedSource ?? ""}
                onChange={(e) =>
                  void runAction((c) => c.selectSource(e.target.value), true)
                }
              >
                {(engineState?.sources ?? []).map((src) => (
                  <option key={src} value={src}>
                    {src}
                  </option>
                ))}
              </select>
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.fft")}</span>
              </div>
              <div className="dock-grid-3">
                <label className="dock-field">
                  <span>{tr("dock.fftSize")}</span>
                  <select
                    className="select-mono"
                    value={fftSize}
                    disabled={!connected}
                    onChange={(e) => {
                      const next = Number(e.target.value);
                      setFftSize(next);
                      void runAction((c) => c.configureFrontend({ fftSize: next }), false);
                    }}
                  >
                    {FFT_SIZE_OPTIONS.map((sz) => (
                      <option key={sz} value={sz}>
                        {sz}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="dock-field">
                  <span>{tr("dock.fftWindow")}</span>
                  <select
                    className="select-mono"
                    value={fftWindow}
                    disabled={!connected}
                    onChange={(e) => {
                      const next = e.target.value as FftWindowName;
                      setFftWindow(next);
                      void runAction((c) => c.configureFrontend({ fftWindow: next }), false);
                    }}
                  >
                    {FFT_WINDOW_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="dock-field">
                  <span>{tr("dock.fftRate")}</span>
                  <select
                    className="select-mono"
                    value={fftRate}
                    disabled={!connected}
                    onChange={(e) => {
                      const next = Number(e.target.value);
                      setFftRate(next);
                      void runAction((c) => c.configureFrontend({ fftRate: next }), false);
                    }}
                  >
                    {FFT_RATE_OPTIONS.map((fps) => (
                      <option key={fps} value={fps}>
                        {fps} fps
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <div className="dock-row">
                <span className="dock-label">{tr("dock.fftFloor")}</span>
                <span className="mono muted">{fftMin} dBFS</span>
              </div>
              <input
                type="range"
                min={FFT_DB_MIN_LIMIT}
                max={FFT_DB_MAX_LIMIT - 10}
                step={1}
                value={fftMin}
                disabled={!connected}
                aria-label={tr("dock.fftFloor")}
                onChange={(e) => {
                  const clamped = clampFftRange(Number(e.target.value), fftMax);
                  setFftMin(clamped.min);
                  setFftMax(clamped.max);
                  void runAction((c) => c.setFftRange(clamped.min, clamped.max), false);
                }}
              />
              <div className="dock-row">
                <span className="dock-label">{tr("dock.fftCeiling")}</span>
                <span className="mono muted">{fftMax} dBFS</span>
              </div>
              <input
                type="range"
                min={FFT_DB_MIN_LIMIT + 10}
                max={FFT_DB_MAX_LIMIT}
                step={1}
                value={fftMax}
                disabled={!connected}
                aria-label={tr("dock.fftCeiling")}
                onChange={(e) => {
                  const clamped = clampFftRange(fftMin, Number(e.target.value));
                  setFftMin(clamped.min);
                  setFftMax(clamped.max);
                  void runAction((c) => c.setFftRange(clamped.min, clamped.max), false);
                }}
              />
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.recording")}</span>
              </div>
              <div className="dock-row-gap">
                <button
                  type="button"
                  className={`btn btn-xs dock-flex-1${wavActive ? " dock-btn-danger" : ""}`}
                  disabled={!connected || busy}
                  onClick={() =>
                    void runAction(async (c) => {
                      const info = wavActive ? await c.recorderStop() : await c.recorderStart();
                      if (!wavActive) setLastSaved(info.dataPath);
                    }, true)
                  }
                >
                  {wavActive ? tr("dock.wavStop") : tr("dock.wavStart")}
                </button>
                <button
                  type="button"
                  className={`btn btn-xs dock-flex-1${sigmfActive ? " dock-btn-danger" : ""}`}
                  disabled={!connected || busy}
                  onClick={() =>
                    void runAction(async (c) => {
                      const info = sigmfActive ? await c.sigmfStop() : await c.sigmfStart();
                      if (sigmfActive && info.metaPath) setLastSaved(info.metaPath);
                    }, true)
                  }
                >
                  {sigmfActive ? tr("dock.sigmfStop") : tr("dock.sigmfStart")}
                </button>
              </div>
              {lastSaved && <div className="mono muted dock-meta dock-truncate">{lastSaved}</div>}
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.replay")}</span>
                <label className="dock-check">
                  <input
                    type="checkbox"
                    checked={replayEnabled}
                    disabled={!connected || busy}
                    onChange={(e) =>
                      void runAction(
                        (c) => c.replayConfigure({ enabled: e.target.checked, seconds: replaySeconds }),
                        true,
                      )
                    }
                  />
                  <span>{replaySeconds}s</span>
                </label>
              </div>
              <input
                type="range"
                min={15}
                max={60}
                step={5}
                value={replaySeconds}
                disabled={!connected}
                aria-label={tr("dock.replay")}
                onChange={(e) => {
                  const s = clampReplaySeconds(Number(e.target.value));
                  setReplaySeconds(s);
                  if (replayEnabled) {
                    void runAction((c) => c.replayConfigure({ enabled: true, seconds: s }), true);
                  }
                }}
              />
              <button
                type="button"
                className="btn btn-xs"
                disabled={!connected || !replayEnabled || busy}
                onClick={() =>
                  void runAction(async (c) => {
                    const dump = await c.replayDumpLast(replaySeconds);
                    setLastSaved(dump.metaPath);
                  }, false)
                }
              >
                {tr("dock.replayDump", { s: replaySeconds })}
              </button>
            </div>

            <div className="dock-sec">
              <div className="dock-sec-head">
                <span className="dock-sec-title">{tr("dock.recordings")}</span>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={!connected || busy}
                  onClick={() => void handleRefreshRecordings()}
                >
                  {tr("dock.refresh")}
                </button>
              </div>
              <div className="dock-list dock-rec-list">
                {recordings.length === 0 ? (
                  <span className="muted dock-meta">{tr("dock.noRecordings")}</span>
                ) : (
                  recordings.map((file) => {
                    const canLoad = file.name.endsWith(".sigmf-meta");
                    const fullPath = recordingsDir ? `${recordingsDir}/${file.name}` : file.name;
                    return (
                      <div key={file.name} className="dock-rec-item">
                        <div className="dock-rec-info">
                          <span className="mono dock-truncate" title={file.name}>
                            {file.name}
                          </span>
                          <span className="mono muted dock-meta">{formatBytes(file.bytes)}</span>
                        </div>
                        {canLoad && (
                          <button
                            type="button"
                            className="btn btn-xs"
                            disabled={!connected || busy}
                            onClick={() => void runAction((c) => c.sigmfLoad(fullPath, true), true)}
                          >
                            {tr("dock.load")}
                          </button>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>

            <div className="dock-sec">
              <div className="dock-row">
                <span className="dock-label">{tr("dock.rigctl")}</span>
                <span className={`dock-pill${engineState?.rigctl?.listening ? " dock-pill-ok" : ""}`}>
                  {engineState?.rigctl?.listening
                    ? `${tr("dock.listening")} :${engineState.rigctl.port ?? 4532}`
                    : tr("dock.off")}
                </span>
              </div>
              {engineState?.rigctl?.clientConnected && (
                <div className="mono muted dock-meta">{tr("dock.client")}</div>
              )}
              <div className="dock-row">
                <span className="dock-label muted">{tr("dock.unavailableDsp")}</span>
                <span className="mono muted dock-meta">NB · FM-NR · HPF · DC · IQ</span>
              </div>
            </div>
          </div>
        )}
      </div>
    </aside>
  );
}
