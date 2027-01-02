/**
 * The station's location (QTH). It is configured on `serve`, which reports it in
 * `engine.getState`, so that every client uses the receiver's. There is no default: unset
 * means unset. Conversions ported from SDRStudio.
 */
export interface Qth {
  lat: number;
  lon: number;
}

/** Where earlier versions kept a QTH typed in this browser. Removed, never read. */
export const LEGACY_QTH_STORAGE_KEY = "cq-studio.qth.v1";

const RAD = Math.PI / 180;

/** `station` of `engine.getState`: `null` when not configured, absent from older servers. */
export type Station =
  | { status: "offline" | "oldServer" | "unset"; qth: null }
  | { status: "set"; qth: Qth };

export function stationOf(state: { station?: { latDeg: number; lonDeg: number } | null } | null): Station {
  if (!state) return { status: "offline", qth: null };
  if (state.station === undefined) return { status: "oldServer", qth: null };
  const { latDeg: lat, lonDeg: lon } = state.station ?? {};
  return typeof lat === "number" && typeof lon === "number" && Math.abs(lat) <= 90 && Math.abs(lon) <= 180
    ? { status: "set", qth: { lat, lon } }
    : { status: "unset", qth: null };
}

/** Six character Maidenhead locator. */
export function latLonToGrid(latDeg: number, lonDeg: number): string {
  const lon = Math.max(-180, Math.min(179.9999, lonDeg)) + 180;
  const lat = Math.max(-90, Math.min(89.9999, latDeg)) + 90;
  return (
    String.fromCharCode(65 + Math.floor(lon / 20), 65 + Math.floor(lat / 10)) +
    String(Math.floor((lon % 20) / 2)) +
    String(Math.floor(lat % 10)) +
    String.fromCharCode(97 + Math.floor(((lon % 2) / 2) * 24), 97 + Math.floor((lat % 1) * 24))
  );
}

/** Great circle distance and initial bearing from `from` to `to`. */
export function distanceBearing(from: Qth, to: Qth): { km: number; deg: number } {
  const lat1 = from.lat * RAD;
  const lat2 = to.lat * RAD;
  const dLat = lat2 - lat1;
  const dLon = (to.lon - from.lon) * RAD;
  const a = Math.sin(dLat / 2) ** 2 + Math.cos(lat1) * Math.cos(lat2) * Math.sin(dLon / 2) ** 2;
  const y = Math.sin(dLon) * Math.cos(lat2);
  const x = Math.cos(lat1) * Math.sin(lat2) - Math.sin(lat1) * Math.cos(lat2) * Math.cos(dLon);
  return {
    km: 6371 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a)),
    deg: ((Math.atan2(y, x) / RAD) % 360 + 360) % 360,
  };
}

export function dropLegacyQth(storage: Pick<Storage, "removeItem">): void {
  try {
    storage.removeItem(LEGACY_QTH_STORAGE_KEY);
  } catch {
    /* storage blocked */
  }
}
