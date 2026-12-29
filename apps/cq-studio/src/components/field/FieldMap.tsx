import { useCallback, useEffect, useMemo, useState } from "react";
import { aprsComment } from "../../lib/describe";
import { MAP_LAYERS, formatBearing, formatKm, mapTargets, type MapLayer, type MapTarget } from "../../lib/field";
import { tr } from "../../lib/i18n";
import { latLonToGrid } from "../../lib/qth";
import { splitTrack, tleNote, type SatelliteReport } from "../../lib/satellite";
import { TRACK_AGE, formatAge, type Track } from "../../lib/tracks";
import TrackMap from "../TrackMap";
import type { FieldShellProps } from "./FieldShell";
import { moduleName } from "./names";

const POLL_MS = 5000;

const layerOf = (t: Track) => t.id.slice(0, t.id.indexOf(":"));
const fadeOf = (t: Track) => TRACK_AGE[layerOf(t)]?.fadeMs ?? Infinity;
const classOf = (t: Track) => `track-kind-${layerOf(t)}`;

/** Satellite positions, only while their layer is on. */
function useSatellites(on: boolean, props: FieldShellProps) {
  const { qth, fetchPasses } = props;
  const [report, setReport] = useState<SatelliteReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const connected = props.connState === "connected";
  useEffect(() => {
    setReport(null);
    setError(null);
    if (!on || !qth || !connected) return;
    let live = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const next = await fetchPasses(qth);
        if (!live) return;
        setReport(next);
        setError(null);
      } catch (err) {
        if (live) setError(err instanceof Error ? err.message : String(err));
      }
      if (live) timer = window.setTimeout(() => void poll(), POLL_MS);
    };
    void poll();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
    // `fetchPasses` is a new function on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [on, qth, connected]);
  return { report, error };
}

function detail(t: MapTarget): string {
  const parts =
    t.layer === "adsb"
      ? [
          t.altitudeFt === undefined ? null : `${Math.round(t.altitudeFt)} ft`,
          t.speedKt === undefined ? null : `${Math.round(t.speedKt)} kt`,
          t.headingDeg === undefined ? null : `${tr("view.heading")} ${formatBearing(t.headingDeg)}`,
        ]
      : t.layer === "ais"
        ? [t.info, t.speedKt === undefined ? null : `${t.speedKt.toFixed(1)} kn`]
        : [t.info ? aprsComment(t.info) : null];
  return parts.filter(Boolean).join(" · ");
}

export default function FieldMap(props: FieldShellProps) {
  const { history, qth, nowMs, engineState, connState } = props;
  const running = connState === "connected" && Boolean(engineState?.running);
  const [hidden, setHidden] = useState<ReadonlySet<MapLayer>>(new Set());
  const [sat, setSat] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [recenter, setRecenter] = useState(0);
  const satellites = useSatellites(sat, props);

  const all = useMemo(() => mapTargets(history, MAP_LAYERS, qth, nowMs, running), [history, qth, nowMs, running]);
  const targets = all.filter((t) => !hidden.has(t.layer));
  const satTracks: Track[] = (satellites.report?.satellites ?? []).flatMap((s) =>
    s.position
      ? [
          {
            id: `sat:${s.noradId}`,
            name: s.name.replace("Meteor-M ", ""),
            lat: s.position.latDeg,
            lon: s.position.lonDeg,
            trail: [],
            segments: selectedId === `sat:${s.noradId}` ? splitTrack(s.track) : [],
            lastSeenMs: nowMs,
          },
        ]
      : [],
  );
  const selected = targets.find((t) => t.id === selectedId) ?? null;
  const select = useCallback((id: string) => setSelectedId(id), []);

  return (
    <>
      <div className="f-col f-map-col">
        <div className="f-chips">
          {MAP_LAYERS.map((layer) => (
            <button
              key={layer}
              type="button"
              className={`f-btn${hidden.has(layer) ? "" : " f-btn-active"}`}
              aria-pressed={!hidden.has(layer)}
              onClick={() =>
                setHidden((prev) => {
                  const next = new Set(prev);
                  if (!next.delete(layer)) next.add(layer);
                  return next;
                })
              }
            >
              {moduleName(layer)} {all.filter((t) => t.layer === layer).length}
            </button>
          ))}
          {/* Positions are computed for a place: there is no satellite layer without one. */}
          {qth && (
            <button type="button" className={`f-btn${sat ? " f-btn-active" : ""}`} aria-pressed={sat} onClick={() => setSat((v) => !v)}>
              SAT
            </button>
          )}
          <button
            type="button"
            className="f-btn"
            onClick={() => {
              if (!qth) return props.onOpenSettings();
              setSat(false);
              setRecenter((n) => n + 1);
            }}
          >
            {qth ? `QTH ${latLonToGrid(qth.lat, qth.lon)}` : "QTH"}
          </button>
        </div>
        {satellites.error && <div className="f-pill f-pill-danger">{satellites.error}</div>}
        {/* Why a satellite is missing or old: orbit data still being fetched, or unusable. */}
        {satellites.report?.satellites.map((s) => {
          const note = tleNote(s, nowMs);
          return note ? (
            <div className="f-pill f-pill-warn" key={s.noradId}>
              {s.name}: {note}
            </div>
          ) : null;
        })}
        <div className="f-map">
          <TrackMap
            key={sat ? "world" : "local"}
            tracks={sat ? [...targets, ...satTracks] : targets}
            qth={qth}
            selectedId={selectedId}
            onSelect={select}
            nowMs={nowMs}
            fadeMs={Infinity}
            fadeOf={fadeOf}
            classOf={classOf}
            maxZoom={9}
            world={sat}
            hitPx={48}
            recenter={recenter}
          />
        </div>
      </div>

      <div className="f-col f-map-side">
        {selected && (
          <section className="f-card f-target" aria-live="polite">
            <div>
              <strong className="mono">{selected.name}</strong>
              <span className="mono">{detail(selected)}</span>
              <span className="mono muted">
                {moduleName(selected.layer)} · {formatAge(nowMs - selected.lastSeenMs)}
              </span>
            </div>
            <div className="f-target-side">
              {selected.km !== undefined && <strong className="mono">{formatKm(selected.km)}</strong>}
              {selected.bearingDeg !== undefined && (
                <span className="mono">
                  {tr("view.bearing")} {formatBearing(selected.bearingDeg)}
                </span>
              )}
              {selected.layer === "adsb" && (
                <a
                  className="f-btn"
                  href={`https://www.planespotters.net/hex/${encodeURIComponent(selected.id.slice(5).toUpperCase())}`}
                  target="_blank"
                  rel="noreferrer"
                  aria-label={`${selected.name} planespotters.net`}
                >
                  ↗
                </a>
              )}
            </div>
          </section>
        )}
        {targets.length > 0 && (
          <section className="f-card f-feed">
            <header>
              <span>{tr(qth ? "field.nearest" : "field.latest")}</span>
              <span className="mono">{targets.length}</span>
            </header>
            <div className="f-list">
              {targets.map((t) => (
                <button
                  key={t.id}
                  type="button"
                  className="f-item f-item-target"
                  aria-pressed={t.id === selectedId}
                  onClick={() => setSelectedId(t.id)}
                >
                  <strong>{t.name}</strong>
                  <span>{t.layer === "adsb" && t.altitudeFt !== undefined ? `${Math.round(t.altitudeFt)} ft` : moduleName(t.layer)}</span>
                  <span>{t.km === undefined ? formatAge(nowMs - t.lastSeenMs) : formatKm(t.km)}</span>
                  <span>{t.bearingDeg === undefined ? "" : formatBearing(t.bearingDeg)}</span>
                </button>
              ))}
            </div>
          </section>
        )}
      </div>
    </>
  );
}
