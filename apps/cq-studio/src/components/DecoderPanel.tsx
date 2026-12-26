import { useMemo, useState } from "react";
import type { DecoderEventRow, DecoderStatus } from "../bridge/types";
import {
  buildExportFilename,
  formatDecoderEventsCsv,
  formatDecoderEventsJsonl,
} from "../lib/exportFormat";

export interface DecoderPanelProps {
  decoders: DecoderStatus[];
  events: DecoderEventRow[];
  connected: boolean;
  onToggleDecoder: (decoder: DecoderStatus) => void;
  onClearEvents: () => void;
}

function formatTime(tsMs: number): string {
  if (!Number.isFinite(tsMs)) return "—";
  const d = new Date(tsMs);
  if (Number.isNaN(d.getTime())) return "—";
  return d.toISOString().slice(11, 23);
}

function formatFreqMhz(hz: number | undefined): string {
  if (hz === undefined || !Number.isFinite(hz)) return "—";
  return `${(hz / 1_000_000).toFixed(4)} MHz`;
}

/**
 * Live table for `SCON` / decoder events with protocol filter pills,
 * clear button, and compact registered decoder toggles.
 */
export default function DecoderPanel({
  decoders,
  events,
  connected,
  onToggleDecoder,
  onClearEvents,
}: DecoderPanelProps) {
  const [filter, setFilter] = useState<string>("all");

  const protocols = useMemo(() => {
    const set = new Set<string>();
    for (const ev of events) {
      set.add(ev.decoderId);
    }
    for (const dec of decoders) {
      if (dec.enabled) set.add(dec.module);
    }
    return ["all", ...Array.from(set).sort()];
  }, [events, decoders]);

  const filteredEvents = useMemo(() => {
    if (filter === "all") return events;
    return events.filter((ev) => ev.decoderId === filter);
  }, [events, filter]);

  const triggerDownload = (content: string, mimeType: string, ext: string) => {
    if (!content) return;
    const blob = new Blob([content], { type: mimeType });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = buildExportFilename("cq-studio-events", ext);
    document.body.appendChild(link);
    link.click();
    link.remove();
    URL.revokeObjectURL(url);
  };

  const handleExportJsonl = () => {
    triggerDownload(formatDecoderEventsJsonl(filteredEvents), "application/x-ndjson;charset=utf-8", "jsonl");
  };

  const handleExportCsv = () => {
    triggerDownload(formatDecoderEventsCsv(filteredEvents), "text/csv;charset=utf-8", "csv");
  };

  return (
    <section className="panel panel-decoders">
      <div className="panel-header">
        <span>Decoders &amp; Live Events</span>
        <div className="panel-header-actions">
          <span className="mono muted">
            {filteredEvents.length} events · {decoders.length} modules
          </span>
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleExportJsonl}
            disabled={filteredEvents.length === 0}
            aria-label="Export decoder events as JSONL"
            title="Download visible decoder events as JSONL"
          >
            JSONL
          </button>
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleExportCsv}
            disabled={filteredEvents.length === 0}
            aria-label="Export decoder events as CSV"
            title="Download visible decoder events as CSV"
          >
            CSV
          </button>
          <button
            type="button"
            className="btn btn-xs"
            onClick={onClearEvents}
            disabled={events.length === 0}
            aria-label="Clear decoder events"
          >
            Clear
          </button>
        </div>
      </div>

      <div className="filter-bar" role="group" aria-label="Protocol filter">
        {protocols.map((proto) => (
          <button
            key={proto}
            type="button"
            className={`filter-pill${filter === proto ? " filter-pill-active" : ""}`}
            aria-pressed={filter === proto}
            onClick={() => setFilter(proto)}
          >
            {proto.toUpperCase()}
          </button>
        ))}
      </div>

      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              <th scope="col">Time (UTC)</th>
              <th scope="col">Decoder</th>
              <th scope="col">Frequency</th>
              <th scope="col">Message / Callsign</th>
              <th scope="col">SNR</th>
            </tr>
          </thead>
          <tbody>
            {filteredEvents.length === 0 ? (
              <tr>
                <td colSpan={5} className="empty-row muted">
                  No live <code>SCON</code> or decoder events received yet.
                </td>
              </tr>
            ) : (
              filteredEvents.map((ev) => (
                <tr key={ev.id}>
                  <td className="mono muted">{formatTime(ev.timestampMs)}</td>
                  <td>
                    <span className={`pill ${ev.source === "scon" ? "pill-scon" : "pill-on"}`}>
                      {ev.decoderId.toUpperCase()}
                    </span>
                  </td>
                  <td className="mono">{formatFreqMhz(ev.freqHz)}</td>
                  <td className="mono">{ev.message}</td>
                  <td className="mono">
                    {ev.snrDb !== undefined && Number.isFinite(ev.snrDb)
                      ? `${ev.snrDb.toFixed(1)} dB`
                      : "—"}
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>

      {decoders.length > 0 && (
        <div className="decoder-chips" aria-label="Registered decoders">
          {decoders.map((dec) => (
            <button
              key={dec.instance}
              type="button"
              className={`pill decoder-toggle ${dec.enabled ? "pill-on" : "pill-off"}`}
              disabled={!connected}
              aria-pressed={dec.enabled}
              onClick={() => onToggleDecoder(dec)}
              title={`${dec.module} (${dec.instance}) — click to ${dec.enabled ? "disable" : "enable"}`}
            >
              {dec.module.toUpperCase()} {dec.enabled ? "ON" : "OFF"}
            </button>
          ))}
        </div>
      )}
    </section>
  );
}
