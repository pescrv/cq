/**
 * ADS-B aircraft tracking and radar projection from live `decoder.frame` events.
 * Nothing here invents positions: only decoded lat/lon are ever plotted.
 */

export interface AircraftReport {
  icao: string;
  callsign?: string;
  altitudeFt?: number;
  lat?: number;
  lon?: number;
  headingDeg?: number;
}

export interface AircraftTrack extends AircraftReport {
  lastSeenMs: number;
}

export type AircraftTracks = ReadonlyMap<string, AircraftTrack>;

export interface RadarPoint {
  track: AircraftTrack;
  /** Position relative to the plot centre, `-1..1`; `x` is east, `y` is south (SVG). */
  x: number;
  y: number;
}

export interface RadarProjection {
  centerLat: number;
  centerLon: number;
  rangeKm: number;
  points: RadarPoint[];
}

export const ADSB_TRACK_TTL_MS = 5 * 60_000;
export const RADAR_MIN_RANGE_KM = 10;
const KM_PER_DEG_LAT = 110.57;
const KM_PER_DEG_LON_EQUATOR = 111.32;

function finite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

/** Extract an aircraft report from a `decoder.frame` event body, or `null`. */
export function parseAdsbReport(data: unknown): AircraftReport | null {
  if (typeof data !== "object" || data === null) return null;
  const body = data as Record<string, unknown>;
  if (body.decoder !== "adsb" || typeof body.payload !== "object" || body.payload === null) {
    return null;
  }
  const p = body.payload as Record<string, unknown>;
  if (typeof p.icao !== "string" || !p.icao) return null;

  const report: AircraftReport = { icao: p.icao };
  if (typeof p.callsign === "string" && p.callsign.trim()) report.callsign = p.callsign.trim();
  const altitudeFt = finite(p.altitude_ft);
  if (altitudeFt !== undefined) report.altitudeFt = altitudeFt;
  const headingDeg = finite(p.heading_deg);
  if (headingDeg !== undefined) report.headingDeg = headingDeg;
  const lat = finite(p.lat);
  const lon = finite(p.lon);
  if (lat !== undefined && lon !== undefined && Math.abs(lat) <= 90 && Math.abs(lon) <= 180) {
    report.lat = lat;
    report.lon = lon;
  }
  return report;
}

/** Merge a report into the track table and drop aircraft not heard for the TTL. */
export function updateAircraftTracks(
  tracks: AircraftTracks,
  report: AircraftReport,
  nowMs: number,
): Map<string, AircraftTrack> {
  const next = new Map<string, AircraftTrack>();
  for (const [icao, track] of tracks) {
    if (nowMs - track.lastSeenMs <= ADSB_TRACK_TTL_MS) next.set(icao, track);
  }
  next.set(report.icao, { ...next.get(report.icao), ...report, lastSeenMs: nowMs });
  return next;
}

/**
 * Project positioned, non-stale tracks around the centre of their bounding box
 * (the engine does not report the receiver location). Returns `null` when no
 * aircraft has a position yet.
 */
export function projectRadar(tracks: AircraftTracks, nowMs: number): RadarProjection | null {
  const located = Array.from(tracks.values()).filter(
    (t) => t.lat !== undefined && t.lon !== undefined && nowMs - t.lastSeenMs <= ADSB_TRACK_TTL_MS,
  );
  if (located.length === 0) return null;

  const refLon = located[0].lon as number;
  const wrap = (deg: number) => ((((deg + 180) % 360) + 360) % 360) - 180;
  const lats = located.map((t) => t.lat as number);
  const dLons = located.map((t) => wrap((t.lon as number) - refLon));
  const mid = (v: number[]) => (Math.min(...v) + Math.max(...v)) / 2;
  const centerLat = mid(lats);
  const midDLon = mid(dLons);
  const kmPerDegLon = KM_PER_DEG_LON_EQUATOR * Math.cos((centerLat * Math.PI) / 180);

  const offsets = located.map((track, i) => ({
    track,
    east: (dLons[i] - midDLon) * kmPerDegLon,
    north: (lats[i] - centerLat) * KM_PER_DEG_LAT,
  }));
  const farthest = Math.max(...offsets.map((o) => Math.hypot(o.east, o.north)));
  // 15 % headroom keeps the outermost aircraft inside the outer ring.
  const rangeKm = Math.max(RADAR_MIN_RANGE_KM, Math.ceil((farthest * 1.15) / 10) * 10);

  return {
    centerLat,
    centerLon: wrap(refLon + midDLon),
    rangeKm,
    points: offsets.map((o) => ({ track: o.track, x: o.east / rangeKm, y: -o.north / rangeKm })),
  };
}
