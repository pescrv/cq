import { getLang, tr } from "./i18n";

/** The `satellite.passes` report of `serve`, and how it is shown. */

export interface SatelliteStatus {
  noradId: number;
  name: string;
  freqHz: number;
  tle: { epochMs: number; fetchedMs: number } | null;
  fetching: boolean;
  error: string | null;
  position: { latDeg: number; lonDeg: number; altKm: number; elevationDeg: number; azimuthDeg: number } | null;
  /** Latitude and longitude, oldest first. */
  track: [number, number][];
}

export interface SatellitePass {
  noradId: number;
  name: string;
  freqHz: number;
  aosMs: number;
  losMs: number;
  maxElevationDeg: number;
}

export interface SatelliteReport {
  satellites: SatelliteStatus[];
  passes: SatellitePass[];
}

const STALE_TLE_DAYS = 3;

/** An older `serve` does not know the method. */
export function isUnknownMethod(message: string): boolean {
  return /unknown or invalid RPC method/i.test(message);
}

const pad = (n: number) => String(n).padStart(2, "0");

/** Local time of day, with the weekday when it is not today. */
export function formatAos(aosMs: number, nowMs: number): string {
  const at = new Date(aosMs);
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  return at.toDateString() === new Date(nowMs).toDateString()
    ? time
    : `${at.toLocaleDateString(getLang() === "es" ? "es-ES" : "en-GB", { weekday: "short" })} ${time}`;
}

function span(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s >= 3600) return `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
  return `${Math.floor(s / 60)}:${pad(s % 60)}`;
}

/** Time to the start of a pass, or what is left of one in progress. */
export function countdown(pass: SatellitePass, nowMs: number): string {
  return nowMs < pass.aosMs
    ? tr("sat.in", { span: span(pass.aosMs - nowMs) })
    : tr("sat.left", { span: span(pass.losMs - nowMs) });
}

/** What is wrong with a satellite's elements, if anything. */
export function tleNote(sat: SatelliteStatus, nowMs: number): string | null {
  if (!sat.tle) return tr(sat.fetching ? "sat.fetching" : "sat.noTle");
  const days = Math.floor((nowMs - sat.tle.epochMs) / 86_400_000);
  if (!sat.position) return tr("sat.unusable", { days });
  return days >= STALE_TLE_DAYS ? tr("sat.stale", { days }) : null;
}

/** Cut a ground track where it crosses the antimeridian, so no line spans the map. */
export function splitTrack(track: readonly [number, number][]): [number, number][][] {
  const parts: [number, number][][] = [];
  let part: [number, number][] = [];
  for (const [lat, lon] of track) {
    const last = part[part.length - 1];
    if (last && Math.abs(lon - last[1]) > 180) {
      // Both halves reach the edge, at the latitude where the crossing happens.
      const edge = last[1] > 0 ? 180 : -180;
      const unwrapped = lon + 2 * edge;
      const at = last[0] + ((lat - last[0]) * (edge - last[1])) / (unwrapped - last[1]);
      part.push([at, edge]);
      parts.push(part);
      part = [[at, -edge]];
    }
    part.push([lat, lon]);
  }
  if (part.length > 0) parts.push(part);
  return parts;
}
