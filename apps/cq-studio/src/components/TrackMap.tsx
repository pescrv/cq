import { useEffect, useRef } from "react";
import L from "leaflet";
import "leaflet/dist/leaflet.css";
import type { Qth } from "../lib/qth";
import type { Track } from "../lib/tracks";
import { getLang, tr } from "../lib/i18n";

interface TrackMapProps {
  tracks: readonly Track[];
  qth: Qth | null;
  selectedId: string | null;
  onSelect: (id: string) => void;
  nowMs: number;
  fadeMs: number;
  /** Closest zoom when framing the stations. */
  maxZoom: number;
  /** Show the whole world, as wide as the map, in place of framing the stations. */
  world?: boolean;
  /** Side of each marker's hit area. */
  hitPx?: number;
  /** Changing it centres the map on the QTH again. */
  recenter?: number;
  /** How long this track lasts before it dims, in place of `fadeMs`. */
  fadeOf?: (track: Track) => number;
  /** Extra class of a track's marker. */
  classOf?: (track: Track) => string;
}

interface Drawn {
  marker: L.Marker;
  trail: L.Polyline;
  key: string;
}

/** Built as elements, not HTML: names come off the air. */
function icon(track: Track, selected: boolean, hitPx: number, extra: string): L.DivIcon {
  const el = document.createElement("div");
  el.className = `track-marker${selected ? " track-selected" : ""}${extra ? ` ${extra}` : ""}`;
  const shape = document.createElement("span");
  if (track.headingDeg !== undefined) {
    shape.className = "track-arrow";
    shape.style.transform = `rotate(${track.headingDeg}deg)`;
  } else {
    shape.className = "track-dot";
  }
  const label = document.createElement("span");
  label.className = "track-label";
  label.textContent = track.name;
  el.append(shape, label);
  return L.divIcon({ html: el, className: "track-icon", iconSize: [hitPx, hitPx] });
}

export default function TrackMap(props: TrackMapProps) {
  const { tracks, qth, selectedId, nowMs, fadeMs, maxZoom, world, hitPx = 18, recenter, fadeOf, classOf } = props;
  const hostRef = useRef<HTMLDivElement | null>(null);
  const mapRef = useRef<L.Map | null>(null);
  const drawnRef = useRef(new Map<string, Drawn>());
  const qthRef = useRef<L.CircleMarker | null>(null);
  /** Once the user moves the map it stays where they put it. */
  const heldRef = useRef(false);
  const framedRef = useRef("");
  const onSelectRef = useRef(props.onSelect);
  onSelectRef.current = props.onSelect;

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    // Fractional zoom lets the world be exactly as wide as a world map.
    const map = L.map(host, { worldCopyJump: true, zoomSnap: world ? 0 : 1, zoomControl: false }).setView([20, 0], 1);
    L.tileLayer("https://tile.openstreetmap.org/{z}/{x}/{y}.png", {
      maxZoom: 19,
      // OSM's tile policy requires a Referer.
      referrerPolicy: "strict-origin-when-cross-origin",
    }).addTo(map);
    const hold = () => {
      heldRef.current = true;
    };
    for (const type of ["pointerdown", "wheel", "keydown"]) host.addEventListener(type, hold);
    const resize = new ResizeObserver(() => map.invalidateSize());
    resize.observe(host);
    mapRef.current = map;
    return () => {
      resize.disconnect();
      for (const type of ["pointerdown", "wheel", "keydown"]) host.removeEventListener(type, hold);
      map.remove();
      mapRef.current = null;
      drawnRef.current.clear();
      qthRef.current = null;
      framedRef.current = "";
      heldRef.current = false;
    };
  }, []);

  // The map's own words follow the language; the view stays where it is.
  const lang = getLang();
  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    const zoom = L.control.zoom({ zoomInTitle: tr("map.zoomIn"), zoomOutTitle: tr("map.zoomOut") }).addTo(map);
    const credit = `&copy; <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noreferrer">OpenStreetMap</a> ${tr("map.contributors")}`;
    map.attributionControl.addAttribution(credit);
    return () => {
      // The map may already be gone.
      if (mapRef.current !== map) return;
      zoom.remove();
      map.attributionControl.removeAttribution(credit);
    };
  }, [lang]);

  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    qthRef.current?.remove();
    qthRef.current = qth
      ? L.circleMarker([qth.lat, qth.lon], { radius: 6, className: "qth-marker" })
          .bindTooltip("QTH")
          .addTo(map)
      : null;
    heldRef.current = false;
    framedRef.current = "";
  }, [qth]);

  useEffect(() => {
    const map = mapRef.current;
    if (!map) return;
    const drawn = drawnRef.current;
    const placed = tracks.filter((t) => t.lat !== undefined && t.lon !== undefined);
    const ids = new Set(placed.map((t) => t.id));
    for (const [id, d] of drawn) {
      if (ids.has(id)) continue;
      d.marker.remove();
      d.trail.remove();
      drawn.delete(id);
    }
    for (const track of placed) {
      const at: L.LatLngTuple = [track.lat as number, track.lon as number];
      const selected = track.id === selectedId;
      const extra = classOf?.(track) ?? "";
      const key = `${track.name}|${track.headingDeg}|${selected}|${hitPx}|${extra}`;
      let d = drawn.get(track.id);
      if (!d) {
        const marker = L.marker(at, { icon: icon(track, selected, hitPx, extra), title: track.name })
          .on("click", () => onSelectRef.current(track.id))
          .addTo(map);
        d = { marker, trail: L.polyline([], { className: "track-trail" }).addTo(map), key };
        drawn.set(track.id, d);
      } else if (d.key !== key) {
        d.marker.setIcon(icon(track, selected, hitPx, extra));
        d.key = key;
      }
      d.marker.setLatLng(at);
      d.marker.setZIndexOffset(selected ? 1000 : 0);
      d.marker.setOpacity(nowMs - track.lastSeenMs > (fadeOf?.(track) ?? fadeMs) ? 0.4 : 1);
      d.trail.setLatLngs(track.segments ?? track.trail);
    }

    if (heldRef.current) return;
    if (world) {
      // Centred on Greenwich: positions and ground tracks are cut at the antimeridian.
      // Meteor orbits reach 82 degrees, which needs a map at least 0.87 as tall as the world is wide.
      const { x, y } = map.getSize();
      map.setView([0, 0], Math.log2(Math.min(x, y * 1.15) / 256), { animate: false });
      return;
    }
    const points = placed.map((t) => L.latLng(t.lat as number, t.lon as number));
    // With a QTH it stays in the middle; without one, the received positions decide.
    if (qth) points.push(...points.map((p) => L.latLng(2 * qth.lat - p.lat, 2 * qth.lon - p.lng)));
    const signature = `${[...ids].sort().join()}|${qth?.lat},${qth?.lon}`;
    const outside = points.some((p) => !map.getBounds().contains(p));
    if (signature === framedRef.current && !outside) return;
    framedRef.current = signature;
    if (points.length > 0) {
      map.fitBounds(L.latLngBounds(points), { paddingTopLeft: [20, 20], paddingBottomRight: [90, 20], maxZoom, animate: false });
    } else if (qth) {
      map.setView([qth.lat, qth.lon], maxZoom - 1, { animate: false });
    }
  }, [tracks, qth, selectedId, nowMs, fadeMs, maxZoom, world, hitPx, fadeOf, classOf]);

  useEffect(() => {
    if (!recenter || !qth || !mapRef.current) return;
    // Held from here on: framing the stations again would move it off the QTH.
    heldRef.current = true;
    mapRef.current.setView([qth.lat, qth.lon], Math.min(maxZoom, Math.max(mapRef.current.getZoom(), maxZoom - 1)));
    // Only a new request moves the map.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recenter]);

  // A row picked in the table may be off screen.
  useEffect(() => {
    const at = selectedId ? drawnRef.current.get(selectedId)?.marker.getLatLng() : undefined;
    if (at && mapRef.current && !mapRef.current.getBounds().contains(at)) mapRef.current.panTo(at);
  }, [selectedId]);

  return <div ref={hostRef} className="track-map" />;
}
