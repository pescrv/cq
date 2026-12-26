import { useEffect, useState } from "react";
import { projectRadar, type AircraftTracks } from "../lib/adsbRadar";

export interface AdsbRadarProps {
  tracks: AircraftTracks;
  simulated?: boolean;
}

const R = 140;

/** North-up plot of decoded ADS-B positions. */
export default function AdsbRadar({ tracks, simulated = false }: AdsbRadarProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  // Age out silent aircraft even when no new frames arrive.
  useEffect(() => {
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 5000);
    return () => window.clearInterval(timer);
  }, [tracks]);

  const radar = projectRadar(tracks, nowMs);

  return (
    <section className="panel panel-radar">
      <div className="panel-header">
        <span className="panel-header-title">
          <span>ADS-B Radar</span>
          {simulated && <span className="badge badge-simulated">SIMULATED</span>}
        </span>
        {radar && (
          <span className="mono muted">
            {radar.points.length} aircraft · {radar.rangeKm} km · centre{" "}
            {radar.centerLat.toFixed(2)}, {radar.centerLon.toFixed(2)}
          </span>
        )}
      </div>
      <div className="radar-stage">
        {radar ? (
          <svg
            className="radar-svg"
            viewBox="-160 -160 320 320"
            role="img"
            aria-label={`ADS-B plot of ${radar.points.length} aircraft within ${radar.rangeKm} kilometres`}
          >
            {[1 / 3, 2 / 3, 1].map((f) => (
              <circle key={f} className="radar-grid" r={R * f} />
            ))}
            <line className="radar-grid" x1={-R} x2={R} y1={0} y2={0} />
            <line className="radar-grid" x1={0} x2={0} y1={-R} y2={R} />
            <text className="radar-label muted" y={-R - 6} textAnchor="middle">
              N
            </text>
            {radar.points.map(({ track, x, y }) => {
              const name = track.callsign ?? track.icao;
              const alt = track.altitudeFt !== undefined ? `${track.altitudeFt} ft` : "alt —";
              const left = x > 0.4;
              return (
                <g key={track.icao} transform={`translate(${x * R} ${y * R})`}>
                  <title>{`${name} (${track.icao}) · ${alt} · ${track.lat?.toFixed(4)}, ${track.lon?.toFixed(4)}`}</title>
                  {track.headingDeg !== undefined && (
                    <line className="radar-heading" y2={-12} transform={`rotate(${track.headingDeg})`} />
                  )}
                  <circle className="radar-target" r={3.5} />
                  <text className="radar-label" x={left ? -7 : 7} y={-2} textAnchor={left ? "end" : "start"}>
                    {name}
                  </text>
                  <text className="radar-label muted" x={left ? -7 : 7} y={8} textAnchor={left ? "end" : "start"}>
                    {alt}
                  </text>
                </g>
              );
            })}
          </svg>
        ) : (
          <p className="muted">Listening for aircraft positions…</p>
        )}
      </div>
    </section>
  );
}
