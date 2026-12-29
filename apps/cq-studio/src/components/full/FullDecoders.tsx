import { type ReactNode, useEffect, useMemo, useState } from "react";
import type {
  BridgeRemoteState,
  DecoderStatus,
  LoraOptions,
  SCON,
  SFFT,
} from "../../bridge/types";
import { moduleLabel } from "../../lib/activity";
import { CHANNEL_WIDTH_HZ } from "../../lib/bandSignal";
import { aprsComment, describePayload } from "../../lib/describe";
import { buildExportFilename, formatDecoderEventsCsv, formatDecoderEventsJsonl } from "../../lib/exportFormat";
import {
  MAX_CONCURRENT_DECODERS,
  activeDecoderCount,
  canStartConcurrently,
  decoderBadge,
  groupDecoders,
  isValidLoraSyncWord,
} from "../../lib/fullWorkspace";
import { distanceBearing, type Qth } from "../../lib/qth";
import type { SatelliteReport } from "../../lib/satellite";
import { TRACK_AGE, formatAge, type History, type Track } from "../../lib/tracks";
import MiniSpectrum from "../MiniSpectrum";
import SatellitePanel from "../SatellitePanel";
import TrackMap from "../TrackMap";
import ConstellationCanvas from "./ConstellationCanvas";
import "./full-u8.css";

const LORA_SF = [7, 8, 9, 10, 11, 12];
const LORA_BW_HZ = [31_250, 62_500, 125_000, 250_000, 500_000];
const STRIP_KEY = "cq-studio.fullDecoderStrip.v1";

function download(content: string, type: string, ext: string) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const link = document.createElement("a");
  link.href = url;
  link.download = buildExportFilename("cq-studio-events", ext);
  link.click();
  URL.revokeObjectURL(url);
}

function fmtTime(tsMs: number): string {
  return Number.isFinite(tsMs) ? new Date(tsMs).toISOString().slice(11, 19) : "—";
}

function fmtFreq(hz: number | undefined): string {
  return hz !== undefined && Number.isFinite(hz) ? `${(hz / 1e6).toFixed(3)} MHz` : "—";
}

interface FullDecodersProps {
  engineState: BridgeRemoteState | null;
  history: History;
  sfft: SFFT | null;
  scon: SCON | null;
  running: boolean;
  busy: boolean;
  qth: Qth | null;
  nowMs: number;
  selectedModule: string | null;
  onSelectModule: (module: string) => void;
  /** Start an in-span decoder concurrently without retuning or stopping audio. */
  onStartConcurrent: (decoder: DecoderStatus) => void;
  /** Stop one running decoder. */
  onStopDecoder: (decoder: DecoderStatus) => void;
  /** Explicit retune + start for an out-of-span decoder. */
  onTuneAndStart: (module: string) => void;
  onSetLora: (instance: string, options: LoraOptions, freqHz?: number) => void;
  onClearHistory: (module: string) => void;
  fetchPasses: (qth: Qth) => Promise<SatelliteReport>;
  onSetQth: () => void;
  imagery: ReactNode;
}

export default function FullDecoders(props: FullDecodersProps) {
  const { engineState, history, sfft, scon, running, busy, qth, nowMs } = props;
  const decoders = engineState?.decoders ?? [];
  const groups = useMemo(() => groupDecoders(decoders), [decoders]);
  const activeCount = activeDecoderCount(decoders);
  const canAddConcurrent = canStartConcurrently(decoders);

  const selected = useMemo(() => {
    if (props.selectedModule) {
      const hit = decoders.find((d) => d.module === props.selectedModule);
      if (hit) return hit;
    }
    const firstOn = decoders.find((d) => d.enabled);
    if (firstOn) return firstOn;
    return groups[0]?.items[0] ?? decoders[0] ?? null;
  }, [decoders, groups, props.selectedModule]);

  const [selectedTrackId, setSelectedTrackId] = useState<string | null>(null);
  const [stripCollapsed, setStripCollapsed] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(STRIP_KEY) === "1";
    } catch {
      return false;
    }
  });
  const [syncWordInput, setSyncWordInput] = useState("0x12");
  const [syncWordError, setSyncWordError] = useState<string | null>(null);

  useEffect(() => {
    setSelectedTrackId(null);
  }, [selected?.module]);

  const toggleStrip = () => {
    setStripCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(STRIP_KEY, next ? "1" : "0");
      } catch {
        // Ignore storage errors.
      }
      return next;
    });
  };

  const stateSpan = {
    centerFreq: engineState?.centerFreq ?? 0,
    sampleRate: engineState?.sampleRate ?? 0,
  };

  const badge = selected ? decoderBadge(selected, stateSpan) : null;
  const freqs = useMemo(() => {
    if (!selected) return [];
    const list = selected.frequencies?.length ? selected.frequencies : [selected.defaultFrequency];
    return list.filter((f): f is number => f !== undefined);
  }, [selected]);
  const widthHz = selected
    ? (selected.bandwidthHz ?? CHANNEL_WIDTH_HZ[selected.module] ?? 12_500)
    : 12_500;

  const heard = selected ? history[selected.module] : undefined;
  const events = heard?.events ?? [];
  const dropMs = running && selected ? (TRACK_AGE[selected.module]?.dropMs ?? Infinity) : Infinity;
  const tracks: Track[] = useMemo(() => {
    if (!heard) return [];
    return [...heard.tracks.values()]
      .filter((t) => nowMs - t.lastSeenMs <= dropMs)
      .sort((a, b) => a.name.localeCompare(b.name));
  }, [heard, nowMs, dropMs]);

  const isPositioned =
    selected?.module === "adsb" || selected?.module === "ais" || selected?.module === "aprs";
  const isSatellite = selected?.module === "meteor-lrpt";

  const applyLora = (options: LoraOptions) => {
    if (!selected) return;
    props.onSetLora(selected.instance, options, freqs[0]);
  };

  const handleSyncWordSubmit = () => {
    const trimmed = syncWordInput.trim();
    if (!isValidLoraSyncWord(trimmed)) {
      setSyncWordError("Use 0xNN or any");
      return;
    }
    setSyncWordError(null);
    applyLora({ syncWord: trimmed.toLowerCase() === "any" ? "any" : `0x${trimmed.slice(2).toUpperCase()}` });
  };

  return (
    <div className="full-workspace" aria-label="Decoders">
      <div className="full-decoders">
        <aside className="full-dec-rail" aria-label="Decoder list">
          {groups.map((group) => (
            <div key={group.id}>
              <div className="full-dec-group-label">{group.label}</div>
              {group.items.map((dec) => {
                const b = decoderBadge(dec, stateSpan);
                const isSel = selected?.instance === dec.instance;
                return (
                  <button
                    key={dec.instance}
                    type="button"
                    className="full-dec-item"
                    aria-selected={isSel}
                    onClick={() => props.onSelectModule(dec.module)}
                  >
                    <span className="full-dec-item-main">
                      <span className="full-dec-item-name">{moduleLabel(dec.module)}</span>
                      <span className="full-dec-item-freq mono">{fmtFreq(dec.defaultFrequency)}</span>
                    </span>
                    <span className={`full-dec-badge full-dec-badge-${b.tone}`}>
                      {b.kind === "on" && dec.messageCount ? `${b.label} · ${dec.messageCount}` : b.label}
                    </span>
                  </button>
                );
              })}
            </div>
          ))}
          {decoders.length === 0 && (
            <div className="full-dec-empty">No decoders reported</div>
          )}
        </aside>

        <section className="full-dec-center">
          {selected && badge ? (
            <>
              <div className="full-dec-header">
                <span className="full-dec-title">{moduleLabel(selected.module)}</span>
                <span className={`full-dec-badge full-dec-badge-${badge.tone}`}>
                  {badge.label}
                </span>
                <span className="full-dec-meta mono">
                  {freqs.length ? freqs.map((f) => (f / 1e6).toFixed(3)).join(" / ") + " MHz" : "—"}
                </span>
                <span className="full-dec-meta mono">
                  {selected.messageCount ?? 0} msg
                </span>
                <span className="full-dec-meta mono">
                  {activeCount}/{MAX_CONCURRENT_DECODERS} active
                </span>
                {selected.droppedBlocks ? (
                  <span className="badge badge-loss">{selected.droppedBlocks} dropped</span>
                ) : null}

                <span className="full-dec-spacer" />

                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={events.length === 0}
                  onClick={() => download(formatDecoderEventsCsv(events), "text/csv", "csv")}
                >
                  CSV
                </button>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={events.length === 0}
                  onClick={() => download(formatDecoderEventsJsonl(events), "application/x-ndjson", "jsonl")}
                >
                  JSONL
                </button>
                <button
                  type="button"
                  className="btn btn-xs"
                  disabled={events.length === 0}
                  onClick={() => props.onClearHistory(selected.module)}
                >
                  Clear
                </button>

                {selected.enabled ? (
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled={busy}
                    onClick={() => props.onStopDecoder(selected)}
                  >
                    Stop
                  </button>
                ) : badge.kind === "in-span" ? (
                  <button
                    type="button"
                    className="btn btn-xs btn-primary"
                    disabled={busy || !running || !canAddConcurrent}
                    title={canAddConcurrent ? "Start in current span without retuning" : `Max ${MAX_CONCURRENT_DECODERS} concurrent decoders`}
                    onClick={() => props.onStartConcurrent(selected)}
                  >
                    {canAddConcurrent ? "Start" : `Limit ${MAX_CONCURRENT_DECODERS}/${MAX_CONCURRENT_DECODERS}`}
                  </button>
                ) : badge.kind === "retune" ? (
                  <button
                    type="button"
                    className="btn btn-xs btn-primary"
                    disabled={busy || !running}
                    onClick={() => props.onTuneAndStart(selected.module)}
                  >
                    {`Tune ${selected.defaultFrequency !== undefined ? (selected.defaultFrequency / 1e6).toFixed(3) : ""} & Start`}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled
                    title={selected.unavailable ?? "Out of range"}
                  >
                    OOR
                  </button>
                )}
              </div>

              {selected.module === "lora" && (
                <div className="full-dec-lora-bar">
                  <label>
                    <span>SF</span>
                    <select
                      className="select-mono spectrum-select"
                      value={selected.spreadingFactor ?? 7}
                      disabled={busy || !selected.enabled}
                      onChange={(e) => applyLora({ spreadingFactor: Number(e.target.value) })}
                    >
                      {LORA_SF.map((sf) => (
                        <option key={sf} value={sf}>{`SF${sf}`}</option>
                      ))}
                    </select>
                  </label>
                  <label>
                    <span>BW</span>
                    <select
                      className="select-mono spectrum-select"
                      value={selected.bandwidthHz ?? 125_000}
                      disabled={busy || !selected.enabled}
                      onChange={(e) => applyLora({ bandwidthHz: Number(e.target.value) })}
                    >
                      {LORA_BW_HZ.map((bw) => (
                        <option key={bw} value={bw}>{`${bw / 1000} kHz`}</option>
                      ))}
                    </select>
                  </label>
                  <label>
                    <span>Sync</span>
                    <input
                      className="full-dec-sync-input"
                      type="text"
                      value={syncWordInput}
                      disabled={busy || !selected.enabled}
                      onChange={(e) => setSyncWordInput(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") handleSyncWordSubmit();
                      }}
                      aria-label="LoRa syncWord"
                    />
                  </label>
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled={busy || !selected.enabled}
                    onClick={handleSyncWordSubmit}
                  >
                    Apply
                  </button>
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled={busy || !selected.enabled}
                    onClick={() => {
                      setSyncWordInput("0x12");
                      setSyncWordError(null);
                      applyLora({ syncWord: "0x12" });
                    }}
                  >
                    0x12
                  </button>
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled={busy || !selected.enabled}
                    onClick={() => {
                      setSyncWordInput("0x34");
                      setSyncWordError(null);
                      applyLora({ syncWord: "0x34" });
                    }}
                  >
                    0x34
                  </button>
                  <button
                    type="button"
                    className="btn btn-xs"
                    disabled={busy || !selected.enabled}
                    onClick={() => {
                      setSyncWordInput("any");
                      setSyncWordError(null);
                      applyLora({ syncWord: "any" });
                    }}
                  >
                    any
                  </button>
                  {syncWordError && <span className="text-danger">{syncWordError}</span>}
                </div>
              )}

              {selected.lastError && (
                <div className="full-hist-error mono">{selected.lastError}</div>
              )}

              {isSatellite ? (
                <div className="full-dec-body-sat">
                  <SatellitePanel
                    qth={qth}
                    nowMs={nowMs}
                    busy={busy}
                    fetchReport={props.fetchPasses}
                    onTune={() => props.onTuneAndStart("meteor-lrpt")}
                    onSetQth={props.onSetQth}
                  />
                  {props.imagery}
                </div>
              ) : isPositioned ? (
                <div className="full-dec-body">
                  <div className="full-dec-pane">
                    <div className="full-dec-pane-head">
                      <span>{`MAP · ${tracks.length} TRACKS`}</span>
                      <span className="mono">{fmtFreq(selected.defaultFrequency)}</span>
                    </div>
                    <div className="full-dec-map-wrap">
                      <TrackMap
                        tracks={tracks}
                        qth={qth}
                        selectedId={selectedTrackId}
                        onSelect={setSelectedTrackId}
                        nowMs={nowMs}
                        fadeMs={TRACK_AGE[selected.module]?.fadeMs ?? 60_000}
                        maxZoom={selected.module === "adsb" ? 10 : 12}
                      />
                    </div>
                  </div>
                  <div className="full-dec-pane">
                    <div className="full-dec-pane-head">
                      <span>ACTIVE TRACKS</span>
                      <span className="mono">{tracks.length}</span>
                    </div>
                    <div className="full-dec-table-wrap">
                      <table className="full-dec-table">
                        <thead>
                          <tr>
                            <th>ID</th>
                            {selected.module === "adsb" && (
                              <>
                                <th>ALT ft</th>
                                <th>KT</th>
                                <th>HDG</th>
                              </>
                            )}
                            {selected.module === "ais" && (
                              <>
                                <th>TYPE</th>
                                <th>KN</th>
                                <th>COG</th>
                              </>
                            )}
                            {selected.module === "aprs" && <th>INFO</th>}
                            {qth && (
                              <>
                                <th>KM</th>
                                <th>BRG</th>
                              </>
                            )}
                            <th>AGE</th>
                          </tr>
                        </thead>
                        <tbody>
                          {tracks.map((t) => {
                            const db =
                              qth && t.lat !== undefined && t.lon !== undefined
                                ? distanceBearing(qth, { lat: t.lat, lon: t.lon })
                                : null;
                            return (
                              <tr
                                key={t.id}
                                aria-selected={selectedTrackId === t.id}
                                onClick={() => setSelectedTrackId(t.id)}
                              >
                                <td className="mono">{t.name}</td>
                                {selected.module === "adsb" && (
                                  <>
                                    <td className="mono">{t.altitudeFt !== undefined ? Math.round(t.altitudeFt) : "—"}</td>
                                    <td className="mono">{t.speedKt !== undefined ? Math.round(t.speedKt) : "—"}</td>
                                    <td className="mono">{t.headingDeg !== undefined ? `${Math.round(t.headingDeg)}°` : "—"}</td>
                                  </>
                                )}
                                {selected.module === "ais" && (
                                  <>
                                    <td>{t.info ?? "—"}</td>
                                    <td className="mono">{t.speedKt !== undefined ? t.speedKt.toFixed(1) : "—"}</td>
                                    <td className="mono">{t.headingDeg !== undefined ? `${Math.round(t.headingDeg)}°` : "—"}</td>
                                  </>
                                )}
                                {selected.module === "aprs" && (
                                  <td className="full-dec-msg-cell">{t.info ? aprsComment(t.info) : "—"}</td>
                                )}
                                {qth && (
                                  <>
                                    <td className="mono">{db ? db.km.toFixed(1) : "—"}</td>
                                    <td className="mono">{db ? `${Math.round(db.deg)}°` : "—"}</td>
                                  </>
                                )}
                                <td className="mono muted">{formatAge(nowMs - t.lastSeenMs)}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                      {tracks.length === 0 && (
                        <div className="full-dec-empty">No tracks decoded</div>
                      )}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="full-dec-body">
                  <div className="full-dec-pane">
                    <ConstellationCanvas scon={scon} />
                  </div>
                  <div className="full-dec-pane">
                    <div className="full-dec-pane-head">
                      <span>EVENTS</span>
                      <span className="mono">{events.length}</span>
                    </div>
                    <div className="full-dec-table-wrap">
                      <table className="full-dec-table">
                        <thead>
                          <tr>
                            <th>UTC</th>
                            <th>SNR</th>
                            <th>MESSAGE</th>
                          </tr>
                        </thead>
                        <tbody>
                          {events.map((ev) => (
                            <tr key={ev.id}>
                              <td className="mono muted">{fmtTime(ev.timestampMs)}</td>
                              <td className="mono">
                                {ev.snrDb !== undefined ? `${ev.snrDb.toFixed(1)}` : "—"}
                              </td>
                              <td className="mono full-dec-msg-cell">
                                {ev.message || describePayload(selected.module, ev.payload) || "—"}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                      {events.length === 0 && (
                        <div className="full-dec-empty">No events decoded</div>
                      )}
                    </div>
                  </div>
                </div>
              )}

              <div className="full-dec-strip">
                <div className="full-dec-strip-bar">
                  <span className="mono">
                    {sfft
                      ? `LO ${(sfft.centerFreqHz / 1e6).toFixed(3)} MHz · ${(sfft.sampleRateHz / 1e6).toFixed(3)} MSPS`
                      : "SPECTRUM"}
                  </span>
                  <button type="button" className="btn btn-xs" onClick={toggleStrip}>
                    {stripCollapsed ? "Show spectrum" : "Hide spectrum"}
                  </button>
                </div>
                {!stripCollapsed && (
                  <div className="full-dec-strip-body">
                    <MiniSpectrum sfft={running ? sfft : null} freqsHz={freqs} widthHz={widthHz} />
                  </div>
                )}
              </div>
            </>
          ) : (
            <div className="full-dec-empty">Select a decoder</div>
          )}
        </section>
      </div>
    </div>
  );
}
