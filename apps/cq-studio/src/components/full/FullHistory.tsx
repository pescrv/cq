import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type {
  HistoryAnswer,
  HistoryKind,
  RecordingsList,
} from "../../bridge/types";
import { formatBytes, formatDurationSec } from "../../lib/fullWorkspace";
import "./full-u8.css";

type HistoryTab = HistoryKind | "recordings";

const HISTORY_TABS: { id: HistoryTab; label: string }[] = [
  { id: "messages", label: "Messages" },
  { id: "signals", label: "Signals" },
  { id: "pictures", label: "Pictures" },
  { id: "coverage", label: "Coverage" },
  { id: "recordings", label: "Recordings" },
];

const WINDOWS = [
  { id: "1h", label: "1 h", ms: 3600_000 },
  { id: "6h", label: "6 h", ms: 6 * 3600_000 },
  { id: "24h", label: "24 h", ms: 24 * 3600_000 },
  { id: "all", label: "All", ms: 0 },
];

function fmtUtc(ms: number): string {
  return Number.isFinite(ms) ? new Date(ms).toISOString().slice(11, 19) : "—";
}

function fmtDateTime(ms: number): string {
  return Number.isFinite(ms) ? new Date(ms).toISOString().slice(0, 19).replace("T", " ") : "—";
}

function fmtMhz(hz: number | undefined): string {
  return hz !== undefined && Number.isFinite(hz) ? (hz / 1e6).toFixed(3) : "—";
}

interface FullHistoryProps {
  connected: boolean;
  queryHistory: (q: {
    sinceMs?: number;
    kind: HistoryKind;
    limit: number;
    startHz?: number;
    endHz?: number;
  }) => Promise<HistoryAnswer>;
  listRecordings: () => Promise<RecordingsList>;
  loadRecording: (metaPath: string) => Promise<void>;
  loadPicture: () => Promise<void>;
  imagery: ReactNode;
}

export default function FullHistory(props: FullHistoryProps) {
  const { connected, loadRecording, loadPicture } = props;
  const queryRef = useRef(props.queryHistory);
  queryRef.current = props.queryHistory;
  const listRef = useRef(props.listRecordings);
  listRef.current = props.listRecordings;

  const [tab, setTab] = useState<HistoryTab>("messages");
  const [windowId, setWindowId] = useState("24h");
  const [startMhz, setStartMhz] = useState("");
  const [endMhz, setEndMhz] = useState("");
  const [answer, setAnswer] = useState<HistoryAnswer | null>(null);
  const [recordings, setRecordings] = useState<RecordingsList | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (!connected) return;
    setLoading(true);
    setError(null);
    try {
      if (tab === "recordings") {
        const list = await listRef.current();
        setRecordings(list);
      } else {
        const win = WINDOWS.find((w) => w.id === windowId);
        const sinceMs = win && win.ms > 0 ? Date.now() - win.ms : undefined;
        const sHz = Number(startMhz) > 0 ? Math.round(Number(startMhz) * 1e6) : undefined;
        const eHz = Number(endMhz) > 0 ? Math.round(Number(endMhz) * 1e6) : undefined;
        const res = await queryRef.current({
          sinceMs,
          kind: tab,
          limit: 200,
          startHz: sHz !== undefined && eHz !== undefined ? sHz : undefined,
          endHz: sHz !== undefined && eHz !== undefined ? eHz : undefined,
        });
        setAnswer(res);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [connected, tab, windowId, startMhz, endMhz]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleLoadRec = async (directory: string, name: string) => {
    setError(null);
    try {
      const fullPath = directory.endsWith("/") ? `${directory}${name}` : `${directory}/${name}`;
      await loadRecording(fullPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="full-workspace" aria-label="History">
      <div className="full-history">
        <div className="full-hist-bar">
          <div className="full-hist-tabs" role="tablist" aria-label="History filter">
            {HISTORY_TABS.map((t) => (
              <button
                key={t.id}
                type="button"
                role="tab"
                className="full-hist-tab"
                aria-selected={tab === t.id}
                onClick={() => setTab(t.id)}
              >
                {t.label}
              </button>
            ))}
          </div>

          {tab !== "recordings" && (
            <>
              <select
                className="select-mono spectrum-select"
                aria-label="Time window"
                value={windowId}
                onChange={(e) => setWindowId(e.target.value)}
              >
                {WINDOWS.map((w) => (
                  <option key={w.id} value={w.id}>{w.label}</option>
                ))}
              </select>

              <label className="full-hist-range">
                <span>Range MHz</span>
                <input
                  className="full-hist-input"
                  type="number"
                  step="0.001"
                  placeholder="start"
                  value={startMhz}
                  onChange={(e) => setStartMhz(e.target.value)}
                  aria-label="Range start MHz"
                />
                <span>–</span>
                <input
                  className="full-hist-input"
                  type="number"
                  step="0.001"
                  placeholder="end"
                  value={endMhz}
                  onChange={(e) => setEndMhz(e.target.value)}
                  aria-label="Range end MHz"
                />
              </label>
            </>
          )}

          <span className="full-dec-spacer" />

          <button
            type="button"
            className="btn btn-xs"
            disabled={!connected || loading}
            onClick={() => void refresh()}
          >
            {loading ? "Loading…" : "Refresh"}
          </button>
        </div>

        {tab !== "recordings" && answer && (
          <div className="full-hist-summary mono">
            <span>{`Monitored: ${formatDurationSec(answer.monitoredSeconds)}`}</span>
            <span>{`Messages: ${answer.messageCount}`}</span>
            <span>{`Signals: ${answer.signalCount} (${answer.steadySignalCount} steady)`}</span>
            <span>{`Threshold: ${answer.detector.thresholdDb.toFixed(1)} dB`}</span>
            <span>{`Blind ±${Math.round(answer.detector.blindAroundCenterHz / 2)} Hz`}</span>
            <span>{`Lost blocks: ${answer.detector.lostBlocks}`}</span>
            {answer.simulated && <span className="badge badge-simulated">SIM</span>}
          </div>
        )}

        {tab !== "recordings" && answer?.range && (
          <div className="full-hist-gaps mono">
            {answer.range.looked.map((s) => (
              <span key={`ok-${s.loHz}-${s.hiHz}`} className="full-hist-span-ok">
                {`Monitored ${fmtMhz(s.loHz)}–${fmtMhz(s.hiHz)} MHz (${formatDurationSec(s.seconds)})`}
              </span>
            ))}
            {answer.range.notLooked.map((s) => (
              <span key={`gap-${s.loHz}-${s.hiHz}`} className="full-hist-span-gap">
                {`Not monitored ${fmtMhz(s.loHz)}–${fmtMhz(s.hiHz)} MHz`}
              </span>
            ))}
          </div>
        )}

        {error && <div className="full-hist-error mono">{error}</div>}

        <div className="full-hist-body">
          {tab === "messages" && (
            <table className="full-dec-table">
              <thead>
                <tr>
                  <th>UTC</th>
                  <th>DECODER</th>
                  <th>FREQ MHz</th>
                  <th>SNR dB</th>
                  <th>MESSAGE</th>
                </tr>
              </thead>
              <tbody>
                {(answer?.messages ?? []).map((m, i) => (
                  <tr key={`${m.timestampMs}-${m.instance}-${i}`}>
                    <td className="mono muted">{fmtUtc(m.timestampMs)}</td>
                    <td className="mono">{m.decoder}</td>
                    <td className="mono">{fmtMhz(m.freqHz)}</td>
                    <td className="mono">{m.snrDb !== undefined ? m.snrDb.toFixed(1) : "—"}</td>
                    <td className="mono full-dec-msg-cell">{m.message}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {tab === "messages" && (answer?.messages.length ?? 0) === 0 && !loading && (
            <div className="full-dec-empty">No messages in selected window</div>
          )}

          {tab === "signals" && (
            <table className="full-dec-table">
              <thead>
                <tr>
                  <th>START</th>
                  <th>END</th>
                  <th>FREQ MHz</th>
                  <th>BW kHz</th>
                  <th>SNR dB</th>
                  <th>dBFS</th>
                  <th>FLAGS</th>
                </tr>
              </thead>
              <tbody>
                {(answer?.signals ?? []).map((s) => (
                  <tr key={s.id}>
                    <td className="mono muted">{fmtUtc(s.startMs)}</td>
                    <td className="mono muted">{fmtUtc(s.endMs)}</td>
                    <td className="mono">{fmtMhz(s.freqHz)}</td>
                    <td className="mono">{(s.bandwidthHz / 1000).toFixed(1)}</td>
                    <td className="mono">{s.snrDb.toFixed(1)}</td>
                    <td className="mono">{s.powerDbfs.toFixed(1)}</td>
                    <td className="mono">
                      {[
                        s.steady ? "steady" : null,
                        s.ongoing ? "ongoing" : null,
                        s.cut ? "cut" : null,
                      ]
                        .filter(Boolean)
                        .join(" · ") || "—"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {tab === "signals" && (answer?.signals.length ?? 0) === 0 && !loading && (
            <div className="full-dec-empty">No signals detected in selected window</div>
          )}

          {tab === "coverage" && (
            <table className="full-dec-table">
              <thead>
                <tr>
                  <th>START</th>
                  <th>END</th>
                  <th>SPAN MHz</th>
                  <th>Fs MSPS</th>
                  <th>DECODERS</th>
                  <th>LOST</th>
                  <th>LOOKS</th>
                </tr>
              </thead>
              <tbody>
                {(answer?.coverage ?? []).map((c, i) => (
                  <tr key={`${c.startMs}-${c.loHz}-${i}`}>
                    <td className="mono muted">{fmtDateTime(c.startMs)}</td>
                    <td className="mono muted">{fmtDateTime(c.endMs)}</td>
                    <td className="mono">{`${fmtMhz(c.loHz)} – ${fmtMhz(c.hiHz)}`}</td>
                    <td className="mono">{(c.sampleRateHz / 1e6).toFixed(3)}</td>
                    <td className="mono">{c.decoders.map((d) => d.id).join(", ") || "—"}</td>
                    <td className="mono">{c.lostBlocks}</td>
                    <td className="mono">{c.looks ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {tab === "coverage" && (answer?.coverage.length ?? 0) === 0 && !loading && (
            <div className="full-dec-empty">No monitored coverage recorded yet</div>
          )}

          {tab === "pictures" && (
            <div className="full-hist-pic">
              {answer?.lastPicture ? (
                <div className="full-hist-summary mono">
                  <span>{answer.lastPicture.decoder}</span>
                  <span>{`${answer.lastPicture.width}×${answer.lastPicture.height} (${answer.lastPicture.channels} ch)`}</span>
                  <span>{`${fmtMhz(answer.lastPicture.centerHz)} MHz`}</span>
                  <span>{fmtDateTime(answer.lastPicture.endMs)}</span>
                  <span>
                    {answer.lastPicture.complete
                      ? "complete"
                      : answer.lastPicture.truncated
                        ? "truncated"
                        : "partial"}
                  </span>
                  <button
                    type="button"
                    className="btn btn-xs btn-primary"
                    onClick={() => void loadPicture()}
                  >
                    Load picture
                  </button>
                </div>
              ) : (
                <div className="full-dec-empty">No pictures stored on server</div>
              )}
              {props.imagery}
            </div>
          )}

          {tab === "recordings" && (
            <>
              {recordings && (
                <div className="full-hist-summary mono">
                  <span>{recordings.directory}</span>
                  <span>{`${recordings.total} file${recordings.total === 1 ? "" : "s"}`}</span>
                </div>
              )}
              <table className="full-dec-table">
                <thead>
                  <tr>
                    <th>FILE</th>
                    <th>SIZE</th>
                    <th>MODIFIED</th>
                    <th>ACTION</th>
                  </tr>
                </thead>
                <tbody>
                  {(recordings?.files ?? []).map((f) => {
                    const isMeta = f.name.endsWith(".sigmf-meta");
                    return (
                      <tr key={f.name}>
                        <td className="mono">{f.name}</td>
                        <td className="mono">{formatBytes(f.bytes)}</td>
                        <td className="mono muted">{fmtDateTime(f.modifiedMs)}</td>
                        <td>
                          {isMeta && recordings ? (
                            <button
                              type="button"
                              className="btn btn-xs btn-primary"
                              onClick={() => void handleLoadRec(recordings.directory, f.name)}
                            >
                              Load
                            </button>
                          ) : (
                            <span className="muted">—</span>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
              {(recordings?.files.length ?? 0) === 0 && !loading && (
                <div className="full-dec-empty">No server recordings found</div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
