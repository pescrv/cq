/**
 * The station's location (QTH). It is stored in this browser only; the Satellite view sends
 * it, rounded, to `serve` to compute passes, which neither stores nor logs it. There is no
 * default: unset means unset. Conversions ported from SDRStudio.
 */
export interface Qth {
  lat: number;
  lon: number;
}

export const QTH_STORAGE_KEY = "cq-studio.qth.v1";

const RAD = Math.PI / 180;

export function isValidQth(lat: unknown, lon: unknown): boolean {
  return (
    typeof lat === "number" &&
    typeof lon === "number" &&
    Math.abs(lat) <= 90 &&
    Math.abs(lon) <= 180
  );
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

/** Centre of a four or six character locator, or `null` if it is not one. */
export function gridToLatLon(grid: string): Qth | null {
  const m = /^([A-R])([A-R])(\d)(\d)(?:([A-X])([A-X]))?$/.exec(grid.trim().toUpperCase());
  if (!m) return null;
  const at = (c: string) => c.charCodeAt(0) - 65;
  const lon = -180 + at(m[1]) * 20 + Number(m[3]) * 2;
  const lat = -90 + at(m[2]) * 10 + Number(m[4]);
  return m[5]
    ? { lon: lon + (at(m[5]) + 0.5) / 12, lat: lat + (at(m[6]) + 0.5) / 24 }
    : { lon: lon + 1, lat: lat + 0.5 };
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

export function loadQth(storage: Pick<Storage, "getItem">): Qth | null {
  try {
    const v = JSON.parse(storage.getItem(QTH_STORAGE_KEY) ?? "null") as Partial<Qth> | null;
    return v && isValidQth(v.lat, v.lon) ? { lat: v.lat as number, lon: v.lon as number } : null;
  } catch {
    return null;
  }
}

export function saveQth(storage: Pick<Storage, "setItem" | "removeItem">, qth: Qth | null): void {
  try {
    if (qth) storage.setItem(QTH_STORAGE_KEY, JSON.stringify(qth));
    else storage.removeItem(QTH_STORAGE_KEY);
  } catch {
    /* storage full or blocked */
  }
}
