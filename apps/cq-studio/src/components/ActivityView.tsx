import { useEffect, useMemo, useRef, useState } from "react";
import type { DecoderStatus, LoraModulation, SFFT } from "../bridge/types";
import { moduleLabel } from "../lib/activity";
import { aprsComment, describePayload } from "../lib/describe";
import { CHANNEL_WIDTH_HZ, channelHasSignal } from "../lib/bandSignal";
import { buildExportFilename, formatDecoderEventsCsv, formatDecoderEventsJsonl } from "../lib/exportFormat";
import { distanceBearing, type Qth } from "../lib/qth";
import { TRACK_AGE, formatAge, type Heard, type Track } from "../lib/tracks";
import type { SatelliteReport } from "../lib/satellite";
import MiniSpectrum from "./MiniSpectrum";
import SatellitePanel from "./SatellitePanel";
import TrackMap from "./TrackMap";
import { tr, type Key } from "../lib/i18n";

const SIGNAL_HOLD_MS = 10_000;

const LORA_SF = [7, 8, 9, 10, 11, 12];
const LORA_BW_HZ = [31_250, 62_500, 125_000, 250_000, 500_000];

interface ActivityViewProps {
  module: string;
  decoder: DecoderStatus | undefined;
  heard: Heard | undefined;
  sfft: SFFT | null;
  running: boolean;
  qth: Qth | null;
  nowMs: number;
  backLabel: string;
  busy: boolean;
  /** On screen without the radio doing it. */
  looking: boolean;
  /** Radio frequency to return to (shown while viewing without retuning). */
  radioHz?: number | null;
  /** The server is losing data right now. */
  losing: boolean;
  onStop: () => void;
  onClear: () => void;
  fetchPasses: (qth: Qth) => Promise<SatelliteReport>;
  /** Start receiving: the radio goes to this activity. */
  onReceive: () => void;
  onSetQth: () => void;
  onSetLora: (modulation: LoraModulation, freqHz: number) => void;
}

interface Column {
  /** A translated heading, or a unit or acronym that is the same in every language. */
  head: Key | "kt" | "kn" | "COG";
  cell: (t: Track) => string;
}

const round = (v: number | undefined) => (v === undefined ? "—" : Math.round(v).toString());

/** Count of what is on the map: one, and any other number. */
const TRACK_COUNT: Record<string, [Key, Key]> = {
  adsb: ["view.aircraft", "view.aircraft"],
  ais: ["view.oneShip", "view.ships"],
  aprs: ["view.oneStation", "view.stations"],
};

const COLUMNS: Record<string, { first: Key; rest: Column[] }> = {
  adsb: {
    first: "view.flight",
    rest: [
      { head: "view.altFt", cell: (t) => round(t.altitudeFt) },
      { head: "kt", cell: (t) => round(t.speedKt) },
      { head: "view.heading", cell: (t) => round(t.headingDeg) },
    ],
  },
  ais: {
    first: "view.ship",
    rest: [
      { head: "view.type", cell: (t) => t.info ?? "—" },
      { head: "kn", cell: (t) => (t.speedKt === undefined ? "—" : t.speedKt.toFixed(1)) },
      { head: "COG", cell: (t) => round(t.headingDeg) },
    ],
  },
  aprs: { first: "view.station", rest: [{ head: "view.text", cell: (t) => (t.info ? aprsComment(t.info) : "—") }] },
};

function download(content: string, type: string, ext: string) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const link = document.createElement("a");
  link.href = url;
  link.download = buildExportFilename("cq-studio-events", ext);
  link.click();
  URL.revokeObjectURL(url);
}

function time(tsMs: number): string {
  return Number.isFinite(tsMs) ? new Date(tsMs).toISOString().slice(11, 19) : "—";
}

/** One activity: what the radio hears, and whether there is anything to hear. */
export default function ActivityView(props: ActivityViewProps) {
  const { module, decoder, heard, sfft, running, qth, nowMs } = props;
  const enabled = Boolean(decoder?.enabled);
  const freqs = useMemo(() => {
    const on = decoder?.frequencies?.length ? decoder.frequencies : [decoder?.defaultFrequency];
    return on.filter((f): f is number => f !== undefined);
  }, [decoder?.frequencies, decoder?.defaultFrequency]);
  const width = decoder?.bandwidthHz ?? CHANNEL_WIDTH_HZ[module] ?? 12_500;

  const [lastSfftMs, setLastSfftMs] = useState(0);
  const [lastSignalMs, setLastSignalMs] = useState(0);
  useEffect(() => {
    if (!sfft) return;
    setLastSfftMs(Date.now());
    if (channelHasSignal(sfft, freqs, width)) setLastSignalMs(Date.now());
  }, [sfft, freqs, width]);

  const lastMs = heard?.events[0]?.receivedMs;
  const receiving = running && nowMs - lastSfftMs < 3000;
  const signal =
    nowMs - lastSignalMs < SIGNAL_HOLD_MS || (lastMs !== undefined && nowMs - lastMs < SIGNAL_HOLD_MS);
  const count = decoder?.messageCount ?? 0;

  const columns = COLUMNS[module];
  // With the source stopped nothing newer can come: the last stations stay.
  const dropMs = running ? (TRACK_AGE[module]?.dropMs ?? Infinity) : Infinity;
  const tracks = useMemo(
    () =>
      [...(heard?.tracks.values() ?? [])]
        .filter((t) => nowMs - t.lastSeenMs <= dropMs)
        .sort((a, b) => a.name.localeCompare(b.name)),
    [heard?.tracks, nowMs, dropMs],
  );

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const tableRef = useRef<HTMLDivElement | null>(null);
  // Scroll the table only, never the page.
  useEffect(() => {
    const box = tableRef.current;
    const row = box?.querySelector<HTMLElement>("tr[aria-selected='true']");
    if (!box || !row) return;
    if (row.offsetTop < box.scrollTop || row.offsetTop + row.offsetHeight > box.scrollTop + box.clientHeight) {
      box.scrollTop = row.offsetTop - box.clientHeight / 2;
    }
  }, [selectedId]);

  const events = heard?.events ?? [];
  // A beacon repeating itself is one row with a count, not a wall of rows.
  const rows: { ev: (typeof events)[number]; times: number }[] = [];
  for (const ev of events) {
    const last = rows[rows.length - 1];
    if (last && last.ev.message === ev.message) last.times += 1;
    else rows.push({ ev, times: 1 });
  }
  const showSnr = events.some((e) => e.snrDb !== undefined);

  const exports = (
    <div className="log-actions">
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
      <button type="button" className="btn btn-xs" disabled={events.length === 0} onClick={props.onClear}>
        {tr("view.clear")}
      </button>
    </div>
  );

  const sf = decoder?.spreadingFactor;
  const bw = decoder?.bandwidthHz;
  const loraSelect = (label: string, value: number, options: number[], text: (v: number) => string, set: (v: number) => LoraModulation) => (
    <select
      className="spectrum-select"
      aria-label={label}
      value={value}
      disabled={props.busy || !enabled}
      onChange={(e) => props.onSetLora(set(Number(e.target.value)), freqs[0])}
    >
      {options.map((v) => (
        <option key={v} value={v}>
          {text(v)}
        </option>
      ))}
    </select>
  );

  const back = (
    <button type="button" className="btn status-stop" disabled={props.busy} onClick={props.onStop}>
      {props.backLabel}
    </button>
  );
  // Without reception: what was received, and for satellites the passes and map too.
  const looking = props.looking || (module === "meteor-lrpt" && !enabled);
  const lossBadge = props.losing && (
    <span className="badge badge-loss" role="status">
      {tr("view.dropping")}
    </span>
  );

  const freqText = freqs.length ? freqs.map((f) => (f / 1e6).toFixed(3)).join(" / ") : null;

  return (
    <div className="activity" aria-label={moduleLabel(module)}>
      {looking ? (
        <section className="panel">
          <div className="status-line">
            {freqText && <span className="status-freq mono">{freqText} MHz</span>}
            <span className="listen listen-viewing">{tr("simple.viewing")}</span>
            {props.radioHz != null && (
              <span className="mono muted">{tr("simple.radioAt", { freq: (props.radioHz / 1e6).toFixed(3) })}</span>
            )}
            <button
              type="button"
              className="btn btn-primary"
              disabled={props.busy || !running || !decoder}
              onClick={props.onReceive}
            >
              {freqText ? tr("simple.tuneAndDecode", { freq: freqText }) : tr("view.receive")}
            </button>
            {lossBadge}
            {back}
          </div>
        </section>
      ) : (
      <section className="panel">
        <div className="status-line">
          <span className="status-freq mono">
            {freqText ? `${freqText} MHz` : "—"}
          </span>
          <span className={`listen${enabled && receiving ? " listen-on" : ""}`}>
            {tr(enabled && receiving ? "view.listening" : "view.notListening")}
          </span>
          {sf !== undefined && bw !== undefined && (
            <>
              {loraSelect("SF", sf, LORA_SF, (v) => `SF${v}`, (v) => ({ spreadingFactor: v, bandwidthHz: bw }))}
              {loraSelect("BW", bw, LORA_BW_HZ, (v) => `${v / 1000} kHz`, (v) => ({ spreadingFactor: sf, bandwidthHz: v }))}
            </>
          )}
          <span className="mono">{count} msg</span>
          {lastMs !== undefined && <span className="mono muted">{tr("view.ago", { age: formatAge(nowMs - lastMs) })}</span>}
          <span className={receiving && signal ? "signal-yes" : "muted"}>
            {tr(receiving ? (signal ? "view.signal" : "view.noSignal") : "spectrum.none")}
          </span>
          {lossBadge}
          {back}
        </div>
        <MiniSpectrum sfft={sfft} freqsHz={freqs} widthHz={width} />
      </section>
      )}

      {module === "meteor-lrpt" && (
        <SatellitePanel
          qth={qth}
          nowMs={nowMs}
          busy={props.busy}
          fetchReport={props.fetchPasses}
          onTune={() => {
            if (!enabled && running) props.onReceive();
          }}
          onSetQth={props.onSetQth}
        />
      )}

      {columns && (
        <div className="track-layout">
          <section className="panel panel-map">
            <TrackMap
              key={module}
              tracks={tracks}
              qth={qth}
              selectedId={selectedId}
              onSelect={setSelectedId}
              nowMs={nowMs}
              fadeMs={TRACK_AGE[module].fadeMs}
              maxZoom={module === "ais" ? 12 : module === "aprs" ? 11 : 9}
            />
          </section>
          <section className="panel panel-log">
            <div className="panel-header">
              <span>{tr(TRACK_COUNT[module][tracks.length === 1 ? 0 : 1], { n: tracks.length })}</span>
              {exports}
            </div>
            <div className="table-wrap" ref={tableRef}>
              <table>
                <thead>
                  <tr>
                    <th scope="col">{tr(columns.first)}</th>
                    {columns.rest.map((c) => (
                      <th scope="col" key={c.head}>
                        {c.head === "kt" || c.head === "kn" || c.head === "COG" ? c.head : tr(c.head)}
                      </th>
                    ))}
                    {qth && <th scope="col">km</th>}
                    {qth && <th scope="col">{tr("view.bearing")}</th>}
                    <th scope="col">{tr("view.age")}</th>
                  </tr>
                </thead>
                <tbody>
                  {tracks.map((t) => {
                    const from =
                      qth && t.lat !== undefined && t.lon !== undefined
                        ? distanceBearing(qth, { lat: t.lat, lon: t.lon })
                        : null;
                    return (
                      <tr
                        key={t.id}
                        aria-selected={t.id === selectedId}
                        className={nowMs - t.lastSeenMs > TRACK_AGE[module].fadeMs ? "stale" : undefined}
                        onClick={() => setSelectedId(t.id)}
                      >
                        <td className="mono">
                          <button type="button" className="row-select">
                            {t.name}
                          </button>
                          {module === "adsb" && (
                            <a
                              className="row-link"
                              href={`https://www.planespotters.net/hex/${encodeURIComponent(t.id.toUpperCase())}`}
                              target="_blank"
                              rel="noreferrer"
                              title="planespotters.net"
                              aria-label={`${t.name} planespotters.net`}
                              onClick={(e) => e.stopPropagation()}
                            >
                              ↗
                            </a>
                          )}
                        </td>
                        {columns.rest.map((c) => (
                          <td className="mono" key={c.head}>
                            {c.cell(t)}
                          </td>
                        ))}
                        {qth && <td className="mono">{from ? from.km.toFixed(from.km < 10 ? 1 : 0) : "—"}</td>}
                        {qth && <td className="mono">{from ? `${Math.round(from.deg) % 360}°` : "—"}</td>}
                        <td className="mono muted">{formatAge(nowMs - t.lastSeenMs)}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </section>
        </div>
      )}

      {!columns && module !== "meteor-lrpt" && module !== "noaa-apt" && (
        <section className="panel panel-log">
          <div className="panel-header">
            <span>{tr(events.length === 1 ? "view.oneMessage" : "view.messages", { n: events.length })}</span>
            {exports}
          </div>
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th scope="col">UTC</th>
                  <th scope="col">{tr("view.message")}</th>
                  {showSnr && <th scope="col">SNR</th>}
                </tr>
              </thead>
              <tbody>
                {rows.map(({ ev, times }) => (
                  <tr key={ev.id}>
                    <td className="mono muted">{time(ev.timestampMs)}</td>
                    <td className="mono message">
                      {describePayload(module, ev.payload) ?? ev.message}
                      {times > 1 && <span className="muted"> ×{times}</span>}
                    </td>
                    {showSnr && (
                      <td className="mono">{ev.snrDb === undefined ? "—" : `${ev.snrDb.toFixed(1)} dB`}</td>
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}
    </div>
  );
}
