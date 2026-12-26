import { useMemo, useState } from "react";
import type { DecoderEventRow, DecoderStatus } from "../bridge/types";
import {
  extractDecoderKinds,
  filterDecoderEvents,
  summarizeDecoderCounts,
} from "../lib/decoderFilter";
import {
  buildExportFilename,
  formatDecoderEventsCsv,
  formatDecoderEventsJsonl,
} from "../lib/exportFormat";
import { canUseVfo } from "../lib/decoderPlan";

export interface DecoderPanelProps {
  decoders: DecoderStatus[];
  events: DecoderEventRow[];
  connected: boolean;
  simulated?: boolean;
  onToggleDecoder: (decoder: DecoderStatus, onVfo?: boolean) => void;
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
  simulated = false,
  onToggleDecoder,
  onClearEvents,
}: DecoderPanelProps) {
  const [filter, setFilter] = useState<string>("all");
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [minSnrInput, setMinSnrInput] = useState<string>("");

  // The last NOAA APT satellites were switched off in 2025.
  const shown = decoders.filter((d) => d.module !== "noaa-apt");

  const counts = useMemo(() => summarizeDecoderCounts(events), [events]);

  const protocols = useMemo(() => {
    const set = new Set<string>(extractDecoderKinds(events));
    for (const dec of decoders) {
      if (dec.enabled && dec.module.trim()) {
        set.add(dec.module.trim().toLowerCase());
      }
    }
    return ["all", ...Array.from(set).sort((a, b) => a.localeCompare(b))];
  }, [events, decoders]);

  const parsedMinSnr = useMemo(() => {
    const trimmed = minSnrInput.trim();
    if (!trimmed) return undefined;
    const value = Number(trimmed);
    return Number.isFinite(value) ? value : undefined;
  }, [minSnrInput]);

  const filteredEvents = useMemo(
    () =>
      filterDecoderEvents(events, {
        query: searchQuery,
        decoder: filter,
        minSnrDb: parsedMinSnr,
      }),
    [events, searchQuery, filter, parsedMinSnr],
  );

  const isFiltered =
    filter !== "all" || searchQuery.trim().length > 0 || parsedMinSnr !== undefined;

  const handleResetFilters = () => {
    setFilter("all");
    setSearchQuery("");
    setMinSnrInput("");
  };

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
        <span className="panel-header-title">
          <span>Decoders &amp; Live Events</span>
          {simulated && <span className="badge badge-simulated">SIMULATED</span>}
        </span>
        <div className="panel-header-actions">
          <span className="badge badge-metric" aria-live="polite">
            {isFiltered
              ? `${filteredEvents.length} / ${counts.total}`
              : `${counts.total}`}{" "}
            events · {decoders.filter((d) => d.enabled).length} active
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

      <div className="filter-bar">
        <div className="filter-pills" role="group" aria-label="Protocol filter">
          {protocols.map((proto) => {
            const count = proto === "all" ? counts.total : (counts.byDecoder[proto] ?? 0);
            return (
              <button
                key={proto}
                type="button"
                className={`filter-pill${filter === proto ? " filter-pill-active" : ""}`}
                aria-pressed={filter === proto}
                onClick={() => setFilter(proto)}
              >
                <span>{proto.toUpperCase()}</span>
                <span className="filter-pill-count">{count}</span>
              </button>
            );
          })}
        </div>

        <div className="filter-controls">
          <input
            type="search"
            className="url-input filter-search-input"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Search decoder, message…"
            aria-label="Search decoder events"
          />
          <input
            type="number"
            step="0.5"
            className="url-input filter-snr-input"
            value={minSnrInput}
            onChange={(e) => setMinSnrInput(e.target.value)}
            placeholder="Min SNR"
            aria-label="Minimum SNR in dB"
            title="Filter events with SNR greater than or equal to this value (dB)"
          />
          {isFiltered && (
            <button
              type="button"
              className="btn btn-xs"
              onClick={handleResetFilters}
              aria-label="Reset decoder event filters"
            >
              Reset
            </button>
          )}
        </div>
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
                  {events.length === 0 ? (
                    "No messages yet."
                  ) : (
                    "No decoder events match the active filter."
                  )}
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
                    {ev.simulated && (
                      <span className="pill pill-sim" title="Simulated IQ event">
                        SIM
                      </span>
                    )}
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

      {shown.length > 0 && (
        <div className="decoder-grid" role="group" aria-label="Decoders">
          {shown.map((dec) => {
            const freqs = dec.enabled && dec.frequencies?.length ? dec.frequencies : null;
            const freqHz = freqs?.[0] ?? dec.defaultFrequency;
            const blocked = !dec.enabled && dec.unavailable !== undefined;
            return (
              <div key={dec.instance} className={`decoder-cell${dec.enabled ? " decoder-cell-on" : ""}`}>
                <button
                  type="button"
                  className="decoder-main"
                  disabled={!connected || blocked}
                  aria-pressed={dec.enabled}
                  title={dec.unavailable ?? (dec.enabled ? "Stop" : "Tune and decode")}
                  onClick={() => onToggleDecoder(dec)}
                >
                  <span className="decoder-name">{dec.module.toUpperCase()}</span>
                  <span className="decoder-freq">
                    {blocked ? "out of range" : freqHz ? (freqHz / 1e6).toFixed(3) : "—"}
                  </span>
                  {dec.enabled && <span className="decoder-count">{dec.messageCount ?? 0}</span>}
                </button>
                {!dec.enabled && canUseVfo(dec) && (
                  <button
                    type="button"
                    className="decoder-vfo"
                    disabled={!connected}
                    title="Decode at the current VFO frequency"
                    aria-label={`Decode ${dec.module.toUpperCase()} at the VFO frequency`}
                    onClick={() => onToggleDecoder(dec, true)}
                  >
                    VFO
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
