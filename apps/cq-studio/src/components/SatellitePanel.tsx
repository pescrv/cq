import { useEffect, useMemo, useRef, useState } from "react";
import type { Qth } from "../lib/qth";
import {
  countdown,
  formatAos,
  isUnknownMethod,
  splitTrack,
  tleNote,
  type SatelliteReport,
} from "../lib/satellite";
import type { Track } from "../lib/tracks";
import TrackMap from "./TrackMap";

/** The satellites move about 35 km in this long. */
const POLL_MS = 5000;

interface SatellitePanelProps {
  qth: Qth | null;
  nowMs: number;
  busy: boolean;
  fetchReport: (qth: Qth) => Promise<SatelliteReport>;
  onTune: () => void;
  onSetQth: () => void;
}

export default function SatellitePanel(props: SatellitePanelProps) {
  const { qth, nowMs } = props;
  const [report, setReport] = useState<SatelliteReport | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [failed, setFailed] = useState(false);
  /** The satellite, and the pass if a row was what was clicked. */
  const [picked, setPicked] = useState<{ id: string; aosMs?: number } | null>(null);
  const fetchRef = useRef(props.fetchReport);
  fetchRef.current = props.fetchReport;

  useEffect(() => {
    setReport(null);
    setUnsupported(false);
    setFailed(false);
    if (!qth) return;
    let live = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const next = await fetchRef.current(qth);
        if (!live) return;
        setReport(next);
        setFailed(false);
      } catch (err) {
        if (!live) return;
        if (isUnknownMethod(err instanceof Error ? err.message : String(err))) return setUnsupported(true);
        setFailed(true);
      }
      timer = window.setTimeout(() => void poll(), POLL_MS);
    };
    void poll();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [qth]);

  const passes = (report?.passes ?? []).filter((p) => p.losMs > nowMs);
  // The map follows the next pass until a satellite is picked.
  const selected = picked?.id ?? (passes[0] ? String(passes[0].noradId) : null);
  // Predictions move by seconds between polls, as the elements are refreshed.
  const isPicked = (noradId: number, aosMs: number) =>
    picked?.aosMs !== undefined && picked.id === String(noradId) && Math.abs(picked.aosMs - aosMs) < 60_000;

  const tracks = useMemo<Track[]>(
    () =>
      (report?.satellites ?? []).flatMap((s) =>
        s.position
          ? [
              {
                id: String(s.noradId),
                name: s.name.replace("Meteor-M ", ""),
                lat: s.position.latDeg,
                lon: s.position.lonDeg,
                trail: [],
                segments: String(s.noradId) === selected ? splitTrack(s.track) : [],
                lastSeenMs: Number.MAX_SAFE_INTEGER,
              },
            ]
          : [],
      ),
    [report, selected],
  );

  const notes = (report?.satellites ?? []).flatMap((s) => {
    const note = tleNote(s, nowMs);
    return note ? [{ id: s.noradId, text: `${s.name}: ${note}`, detail: s.error ?? undefined }] : [];
  });

  if (!qth) {
    return (
      <section className="panel sat-state">
        <button type="button" className="btn btn-primary" onClick={props.onSetQth}>
          Set QTH for pass times
        </button>
      </section>
    );
  }
  if (unsupported || !report) {
    return (
      <section className="panel sat-state muted" role="status">
        {unsupported ? "Update cq-sentinel for pass times" : failed ? "No pass times" : "Computing passes…"}
      </section>
    );
  }

  return (
    <div className="track-layout sat-layout">
      <section className="panel panel-map">
        <TrackMap
          tracks={tracks}
          qth={qth}
          selectedId={selected}
          onSelect={(id) => setPicked({ id })}
          nowMs={nowMs}
          fadeMs={Infinity}
          maxZoom={4}
          world
        />
      </section>
      <section className="panel panel-log">
        <div className="panel-header">
          <span>Passes · 48 h</span>
          {failed && <span className="text-danger">not updating</span>}
        </div>
        {notes.map((n) => (
          <div className="sat-note" key={n.id} title={n.detail}>
            {n.text}
          </div>
        ))}
        <div className="table-wrap">
          <table className="sat-passes">
            <thead>
              <tr>
                <th scope="col">Satellite</th>
                <th scope="col">AOS</th>
                <th scope="col">Min</th>
                <th scope="col">Max</th>
                <th scope="col" />
              </tr>
            </thead>
            <tbody>
              {passes.map((p) => {
                const now = p.aosMs <= nowMs;
                return (
                  <tr
                    key={`${p.noradId}-${Math.round(p.aosMs / 60_000)}`}
                    aria-selected={isPicked(p.noradId, p.aosMs)}
                    className={now ? "sat-now" : undefined}
                    onClick={() => {
                      setPicked({ id: String(p.noradId), aosMs: p.aosMs });
                      if (!props.busy) props.onTune();
                    }}
                  >
                    <td>
                      <button type="button" className="row-select" title={`Tune ${(p.freqHz / 1e6).toFixed(3)} MHz`}>
                        {p.name.replace("-M", "")}
                      </button>
                    </td>
                    <td className="mono">{formatAos(p.aosMs, nowMs)}</td>
                    <td className="mono">{Math.round((p.losMs - p.aosMs) / 60_000)}</td>
                    <td className="mono">{Math.round(p.maxElevationDeg)}°</td>
                    <td className="mono">{countdown(p, nowMs)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        {passes.length === 0 && report.satellites.some((s) => s.position) && (
          <div className="sat-note muted">No passes in 48 h</div>
        )}
      </section>
    </div>
  );
}
