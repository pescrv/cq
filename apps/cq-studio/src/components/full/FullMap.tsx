import { useEffect, useMemo, useRef, useState } from "react";
import L from "leaflet";
import "leaflet/dist/leaflet.css";
import { distanceBearing, latLonToGrid, type Qth } from "../../lib/qth";
import { countdown, formatAos, splitTrack, type SatelliteReport } from "../../lib/satellite";
import { TRACK_AGE, formatAge, type History, type Track } from "../../lib/tracks";
import "./full-u8.css";

type LayerKey = "adsb" | "ais" | "aprs" | "meteor" | "rings";

interface LayerItem {
  key: string;
  layer: "adsb" | "ais" | "aprs" | "meteor";
  track: Track;
}

const RANGE_RINGS_KM = [50, 100, 200];
const SAT_POLL_MS = 10_000;

interface FullMapProps {
  history: History;
  qth: Qth | null;
  nowMs: number;
  running: boolean;
  busy: boolean;
  fetchPasses: (qth: Qth) => Promise<SatelliteReport>;
  onTuneMeteor: () => void;
  onSetQth: () => void;
}

function makeMarkerIcon(item: LayerItem, selected: boolean): L.DivIcon {
  const el = document.createElement("div");
  el.className = `track-marker map-layer-${item.layer === "meteor" ? "sat" : item.layer}${selected ? " track-selected" : ""}`;
  const shape = document.createElement("span");
  if (item.track.headingDeg !== undefined && item.layer !== "meteor") {
    shape.className = "track-arrow";
    shape.style.transform = `rotate(${item.track.headingDeg}deg)`;
  } else {
    shape.className = "track-dot";
  }
  const label = document.createElement("span");
  label.className = "track-label";
  label.textContent = item.track.name;
  el.append(shape, label);
  return L.divIcon({ html: el, className: "track-icon", iconSize: [18, 18] });
}

export default function FullMap(props: FullMapProps) {
  const { history, qth, nowMs, running, busy } = props;
  const hostRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<L.Map | null>(null);
  const layerGroupRef = useRef<L.LayerGroup | null>(null);
  const ringGroupRef = useRef<L.LayerGroup | null>(null);
  const qthMarkerRef = useRef<L.CircleMarker | null>(null);
  const framedRef = useRef(false);

  const [layers, setLayers] = useState<Record<LayerKey, boolean>>({
    adsb: true,
    ais: true,
    aprs: true,
    meteor: true,
    rings: true,
  });
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [satReport, setSatReport] = useState<SatelliteReport | null>(null);
  const fetchRef = useRef(props.fetchPasses);
  fetchRef.current = props.fetchPasses;

  useEffect(() => {
    if (!qth) {
      setSatReport(null);
      return;
    }
    let live = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const next = await fetchRef.current(qth);
        if (live) setSatReport(next);
      } catch {
        // Keep last satellite report if server does not answer.
      }
      timer = window.setTimeout(() => void poll(), SAT_POLL_MS);
    };
    void poll();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [qth]);

  const adsbItems = useMemo<LayerItem[]>(() => {
    const drop = running ? TRACK_AGE.adsb.dropMs : Infinity;
    return [...(history.adsb?.tracks.values() ?? [])]
      .filter((t) => nowMs - t.lastSeenMs <= drop && t.lat !== undefined && t.lon !== undefined)
      .map((t) => ({ key: `adsb:${t.id}`, layer: "adsb", track: t }));
  }, [history.adsb?.tracks, nowMs, running]);

  const aisItems = useMemo<LayerItem[]>(() => {
    const drop = running ? TRACK_AGE.ais.dropMs : Infinity;
    return [...(history.ais?.tracks.values() ?? [])]
      .filter((t) => nowMs - t.lastSeenMs <= drop && t.lat !== undefined && t.lon !== undefined)
      .map((t) => ({ key: `ais:${t.id}`, layer: "ais", track: t }));
  }, [history.ais?.tracks, nowMs, running]);

  const aprsItems = useMemo<LayerItem[]>(() => {
    const drop = running ? TRACK_AGE.aprs.dropMs : Infinity;
    return [...(history.aprs?.tracks.values() ?? [])]
      .filter((t) => nowMs - t.lastSeenMs <= drop && t.lat !== undefined && t.lon !== undefined)
      .map((t) => ({ key: `aprs:${t.id}`, layer: "aprs", track: t }));
  }, [history.aprs?.tracks, nowMs, running]);

  const meteorItems = useMemo<LayerItem[]>(() => {
    return (satReport?.satellites ?? []).flatMap((s) =>
      s.position
        ? [
            {
              key: `meteor:${s.noradId}`,
              layer: "meteor" as const,
              track: {
                id: String(s.noradId),
                name: s.name.replace("Meteor-M ", "M "),
                lat: s.position.latDeg,
                lon: s.position.lonDeg,
                trail: [],
                segments: splitTrack(s.track),
                lastSeenMs: nowMs,
              },
            },
          ]
        : [],
    );
  }, [satReport, nowMs]);

  const visibleItems = useMemo(() => {
    const out: LayerItem[] = [];
    if (layers.adsb) out.push(...adsbItems);
    if (layers.ais) out.push(...aisItems);
    if (layers.aprs) out.push(...aprsItems);
    if (layers.meteor) out.push(...meteorItems);
    return out;
  }, [layers, adsbItems, aisItems, aprsItems, meteorItems]);

  const selected = useMemo(
    () => visibleItems.find((i) => i.key === selectedKey) ?? null,
    [visibleItems, selectedKey],
  );

  const passes = useMemo(
    () => (satReport?.passes ?? []).filter((p) => p.losMs > nowMs),
    [satReport, nowMs],
  );

  // Initialize Leaflet map once.
  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const map = L.map(host, {
      worldCopyJump: true,
      zoomControl: false,
    }).setView(qth ? [qth.lat, qth.lon] : [40.4, -3.7], qth ? 7 : 3);
    L.tileLayer("https://tile.openstreetmap.org/{z}/{x}/{y}.png", {
      maxZoom: 19,
      referrerPolicy: "strict-origin-when-cross-origin",
    }).addTo(map);
    layerGroupRef.current = L.layerGroup().addTo(map);
    ringGroupRef.current = L.layerGroup().addTo(map);
    mapRef.current = map;

    const resize = new ResizeObserver(() => map.invalidateSize());
    resize.observe(host);

    return () => {
      resize.disconnect();
      map.remove();
      mapRef.current = null;
      layerGroupRef.current = null;
      ringGroupRef.current = null;
      qthMarkerRef.current = null;
      framedRef.current = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // QTH marker and range rings.
  useEffect(() => {
    const map = mapRef.current;
    const rings = ringGroupRef.current;
    if (!map || !rings) return;
    qthMarkerRef.current?.remove();
    rings.clearLayers();
    if (!qth) return;

    qthMarkerRef.current = L.circleMarker([qth.lat, qth.lon], {
      radius: 6,
      className: "qth-marker",
    })
      .bindTooltip(`QTH ${latLonToGrid(qth.lat, qth.lon)}`)
      .addTo(map);

    if (layers.rings) {
      for (const km of RANGE_RINGS_KM) {
        L.circle([qth.lat, qth.lon], {
          radius: km * 1000,
          className: "map-range-ring",
          interactive: false,
        }).addTo(rings);
      }
    }

    if (!framedRef.current) {
      map.setView([qth.lat, qth.lon], 7, { animate: false });
      framedRef.current = true;
    }
  }, [qth, layers.rings]);

  // Draw all active track markers and trails.
  useEffect(() => {
    const group = layerGroupRef.current;
    if (!group) return;
    group.clearLayers();

    for (const item of visibleItems) {
      const t = item.track;
      if (t.lat === undefined || t.lon === undefined) continue;
      if (item.layer === "meteor" && t.segments && t.segments.length > 0) {
        L.polyline(t.segments, { className: "map-sat-track", interactive: false }).addTo(group);
      } else if (t.trail.length > 1) {
        L.polyline(t.trail, { className: "track-trail", interactive: false }).addTo(group);
      }
      const m = L.marker([t.lat, t.lon], {
        icon: makeMarkerIcon(item, item.key === selectedKey),
        title: t.name,
      }).on("click", () => setSelectedKey(item.key));
      m.addTo(group);
    }
  }, [visibleItems, selectedKey]);

  const toggleLayer = (key: LayerKey) =>
    setLayers((prev) => ({ ...prev, [key]: !prev[key] }));

  const centerQth = () => {
    const map = mapRef.current;
    if (!map || !qth) return;
    map.setView([qth.lat, qth.lon], 7);
  };

  const selectedDist =
    qth && selected?.track.lat !== undefined && selected?.track.lon !== undefined
      ? distanceBearing(qth, { lat: selected.track.lat, lon: selected.track.lon })
      : null;

  return (
    <div className="full-workspace" aria-label="Unified Map">
      <div className="full-map">
        <div className="full-map-stage">
          <div ref={hostRef} className="full-map-leaflet" />

          <div className="full-map-overlay-tl" role="group" aria-label="Map layers">
            <button
              type="button"
              className="full-map-pill"
              aria-pressed={layers.adsb}
              onClick={() => toggleLayer("adsb")}
            >
              {`ADS-B (${adsbItems.length})`}
            </button>
            <button
              type="button"
              className="full-map-pill"
              aria-pressed={layers.ais}
              onClick={() => toggleLayer("ais")}
            >
              {`AIS (${aisItems.length})`}
            </button>
            <button
              type="button"
              className="full-map-pill"
              aria-pressed={layers.aprs}
              onClick={() => toggleLayer("aprs")}
            >
              {`APRS (${aprsItems.length})`}
            </button>
            <button
              type="button"
              className="full-map-pill"
              aria-pressed={layers.meteor}
              onClick={() => toggleLayer("meteor")}
            >
              {`Meteor (${meteorItems.length})`}
            </button>
            <button
              type="button"
              className="full-map-pill"
              aria-pressed={layers.rings}
              onClick={() => toggleLayer("rings")}
            >
              Rings
            </button>
          </div>

          <div className="full-map-overlay-tr">
            {qth ? (
              <>
                <span className="mono">{`QTH ${latLonToGrid(qth.lat, qth.lon)} (${qth.lat.toFixed(2)}°, ${qth.lon.toFixed(2)}°)`}</span>
                <button type="button" className="btn btn-xs" onClick={centerQth}>
                  Center QTH
                </button>
              </>
            ) : (
              <button type="button" className="btn btn-xs btn-primary" onClick={props.onSetQth}>
                Set QTH
              </button>
            )}
          </div>
        </div>

        <aside className="full-map-side">
          <div className="full-map-card">
            <div className="full-map-card-head">
              <span>SELECTED TARGET</span>
              {selected && (
                <span className="full-dec-badge full-dec-badge-ok">
                  {selected.layer.toUpperCase()}
                </span>
              )}
            </div>
            {selected ? (
              <div className="full-map-kv-grid">
                <div className="full-map-kv">
                  <div className="full-map-kv-label">ID / CALLSIGN</div>
                  <div className="full-map-kv-val mono">{selected.track.name}</div>
                </div>
                <div className="full-map-kv">
                  <div className="full-map-kv-label">
                    {selected.layer === "adsb" ? "ALTITUDE" : "AGE"}
                  </div>
                  <div className="full-map-kv-val mono">
                    {selected.layer === "adsb"
                      ? selected.track.altitudeFt !== undefined
                        ? `${Math.round(selected.track.altitudeFt)} ft`
                        : "—"
                      : formatAge(nowMs - selected.track.lastSeenMs)}
                  </div>
                </div>
                <div className="full-map-kv">
                  <div className="full-map-kv-label">SPEED / HDG</div>
                  <div className="full-map-kv-val mono">
                    {selected.track.speedKt !== undefined
                      ? `${Math.round(selected.track.speedKt)} kt`
                      : "—"}
                    {selected.track.headingDeg !== undefined
                      ? ` · ${Math.round(selected.track.headingDeg)}°`
                      : ""}
                  </div>
                </div>
                <div className="full-map-kv">
                  <div className="full-map-kv-label">RANGE / BRG</div>
                  <div className="full-map-kv-val mono">
                    {selectedDist
                      ? `${selectedDist.km.toFixed(1)} km · ${Math.round(selectedDist.deg)}°`
                      : "—"}
                  </div>
                </div>
              </div>
            ) : (
              <div className="full-dec-empty">No target selected</div>
            )}
          </div>

          <div className="full-map-passes">
            <div className="full-dec-pane-head">
              <span>METEOR PASSES · 48 H</span>
              <span className="mono" style={{ color: "var(--sat-purple)" }}>
                137.900 MHz
              </span>
            </div>
            <div className="full-dec-table-wrap">
              <table className="full-dec-table">
                <thead>
                  <tr>
                    <th>SAT</th>
                    <th>AOS</th>
                    <th>MAX</th>
                    <th>IN</th>
                  </tr>
                </thead>
                <tbody>
                  {passes.map((p) => (
                    <tr
                      key={`${p.noradId}-${Math.round(p.aosMs / 60_000)}`}
                      aria-selected={selectedKey === `meteor:${p.noradId}`}
                      onClick={() => setSelectedKey(`meteor:${p.noradId}`)}
                    >
                      <td className="mono">{p.name.replace("Meteor-M ", "M ")}</td>
                      <td className="mono">{formatAos(p.aosMs, nowMs)}</td>
                      <td className="mono">{`${Math.round(p.maxElevationDeg)}°`}</td>
                      <td className="mono">{countdown(p, nowMs)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {!qth && <div className="full-dec-empty">Set QTH for passes</div>}
              {qth && passes.length === 0 && (
                <div className="full-dec-empty">No upcoming passes</div>
              )}
            </div>
          </div>

          <div className="full-map-side-foot">
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy || !running}
              onClick={props.onTuneMeteor}
            >
              Tune 137.900 &amp; Decode LRPT
            </button>
          </div>
        </aside>
      </div>
    </div>
  );
}
