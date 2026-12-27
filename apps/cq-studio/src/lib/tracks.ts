/**
 * What each activity has heard while the page is open: the message log, and for the
 * positioned services one entry per aircraft, ship or station. Only decoded positions
 * are ever plotted.
 */
import type { DecoderEventRow } from "../bridge/types";

export const MAX_EVENTS = 200;
const MAX_TRAIL = 30;

export interface Track {
  id: string;
  name: string;
  lat?: number;
  lon?: number;
  headingDeg?: number;
  altitudeFt?: number;
  speedKt?: number;
  /** Ship type or APRS comment. */
  info?: string;
  trail: [number, number][];
  /** Drawn instead of `trail` when the line has gaps. */
  segments?: [number, number][][];
  lastSeenMs: number;
}

export interface Heard {
  events: DecoderEventRow[];
  tracks: ReadonlyMap<string, Track>;
}

export type History = Readonly<Record<string, Heard>>;

/** After `fadeMs` silent a marker dims; after `dropMs` it is forgotten. */
export const TRACK_AGE: Readonly<Record<string, { fadeMs: number; dropMs: number }>> = {
  adsb: { fadeMs: 60_000, dropMs: 5 * 60_000 },
  ais: { fadeMs: 6 * 60_000, dropMs: 30 * 60_000 },
  aprs: { fadeMs: 30 * 60_000, dropMs: 4 * 60 * 60_000 },
};

const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
const text = (v: unknown) => (typeof v === "string" && v.trim() ? v.trim() : undefined);

type Report = Omit<Track, "trail" | "lastSeenMs" | "name"> & { name?: string };

/** The station a decoder payload is about, or `null` for services without one. */
export function parseReport(module: string, payload: unknown): Report | null {
  if (typeof payload !== "object" || payload === null) return null;
  const p = payload as Record<string, unknown>;
  let report: Report;
  if (module === "adsb") {
    const id = text(p.icao);
    if (!id) return null;
    report = {
      id,
      name: text(p.callsign),
      altitudeFt: num(p.altitude_ft),
      speedKt: num(p.speed_kt),
      headingDeg: num(p.heading_deg),
    };
  } else if (module === "ais") {
    const id = text(p.mmsi);
    if (!id) return null;
    report = {
      id,
      name: text(p.name),
      info: text(p.vessel_type),
      speedKt: num(p.sog_kt),
      headingDeg: num(p.cog_deg),
    };
  } else if (module === "aprs") {
    const id = text(p.source);
    if (!id) return null;
    report = { id, info: text(p.info) };
  } else {
    return null;
  }
  const lat = num(p.lat);
  const lon = num(p.lon);
  if (lat !== undefined && lon !== undefined && Math.abs(lat) <= 90 && Math.abs(lon) <= 180) {
    report.lat = lat;
    report.lon = lon;
  }
  // A frame carries only some fields: absent ones must not erase what is known.
  return Object.fromEntries(Object.entries(report).filter(([, v]) => v !== undefined)) as unknown as Report;
}

export function updateTracks(
  tracks: ReadonlyMap<string, Track>,
  module: string,
  payload: unknown,
  nowMs: number,
): ReadonlyMap<string, Track> {
  const report = parseReport(module, payload);
  if (!report) return tracks;
  const dropMs = TRACK_AGE[module]?.dropMs ?? Infinity;
  const next = new Map([...tracks].filter(([, t]) => nowMs - t.lastSeenMs <= dropMs));
  const old = next.get(report.id);
  const track: Track = {
    name: report.id,
    trail: [],
    ...old,
    ...report,
    lastSeenMs: nowMs,
  };
  if (report.lat !== undefined && report.lon !== undefined) {
    const last = track.trail[track.trail.length - 1];
    if (!last || last[0] !== report.lat || last[1] !== report.lon) {
      track.trail = [...track.trail, [report.lat, report.lon] as [number, number]].slice(-MAX_TRAIL);
    }
  }
  next.set(report.id, track);
  return next;
}

export function addFrame(
  history: History,
  module: string,
  row: DecoderEventRow,
  payload: unknown,
): History {
  const heard = history[module] ?? { events: [], tracks: new Map<string, Track>() };
  return {
    ...history,
    [module]: {
      events: [row, ...heard.events].slice(0, MAX_EVENTS),
      tracks: updateTracks(heard.tracks, module, payload, row.receivedMs),
    },
  };
}

/** Age in the shortest readable unit. */
export function formatAge(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  return `${Math.floor(s / 3600)} h`;
}
