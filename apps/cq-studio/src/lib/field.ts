/** What the Field level decides without the DOM. */
import type { SourceRecordingInfo } from "../bridge/types";
import { distanceBearing, type Qth } from "./qth";
import { TRACK_AGE, type History, type Track } from "./tracks";

/** The frequency as large digits in MHz: kHz resolution unless the value has more. */
export function formatHeroMhz(hz: number): string {
  if (!Number.isFinite(hz)) return "—";
  const mhz = hz / 1e6;
  return Math.round(hz) % 1000 === 0 ? mhz.toFixed(3) : mhz.toFixed(6).replace(/0+$/, "");
}

export interface SpectrumLink {
  fftSize: number;
  fftRate: number;
}

export const THIN_LINK: SpectrumLink = { fftSize: 1024, fftRate: 15 };
export const FULL_LINK: SpectrumLink = { fftSize: 2048, fftRate: 30 };

export const isThinLink = (l: SpectrumLink) => l.fftSize <= THIN_LINK.fftSize && l.fftRate <= THIN_LINK.fftRate;

const LINK_PREFIX = "cq-studio.fieldLink.v1:";

/** What the server sent before Field changed it, kept until Field is left. */
export function loadPriorLink(storage: Pick<Storage, "getItem">, url: string): SpectrumLink | null {
  try {
    const v = JSON.parse(storage.getItem(LINK_PREFIX + url) ?? "null") as Partial<SpectrumLink> | null;
    return v && Number.isFinite(v.fftSize) && Number.isFinite(v.fftRate)
      ? { fftSize: v.fftSize as number, fftRate: v.fftRate as number }
      : null;
  } catch {
    return null;
  }
}

export function savePriorLink(
  storage: Pick<Storage, "setItem" | "removeItem">,
  url: string,
  link: SpectrumLink | null,
): void {
  try {
    if (link) storage.setItem(LINK_PREFIX + url, JSON.stringify(link));
    else storage.removeItem(LINK_PREFIX + url);
  } catch {
    // Restricted storage: nothing to put back after a reload.
  }
}

export const MAP_LAYERS = ["adsb", "ais", "aprs"] as const;
export type MapLayer = (typeof MAP_LAYERS)[number];

export interface MapTarget extends Track {
  layer: MapLayer;
  km?: number;
  bearingDeg?: number;
}

/**
 * Every positioned station of the given layers: nearest first with a QTH, else the latest
 * heard. While the receiver runs, the silent ones age out as they do in their own views.
 */
export function mapTargets(
  history: History,
  layers: readonly MapLayer[],
  qth: Qth | null,
  nowMs: number,
  running: boolean,
): MapTarget[] {
  const targets = layers.flatMap((layer) =>
    [...(history[layer]?.tracks.values() ?? [])]
      .filter((t) => t.lat !== undefined && t.lon !== undefined)
      .filter((t) => !running || nowMs - t.lastSeenMs <= TRACK_AGE[layer].dropMs)
      .map((t): MapTarget => {
        const from = qth ? distanceBearing(qth, { lat: t.lat as number, lon: t.lon as number }) : null;
        // Ids of different services may collide.
        return { ...t, id: `${layer}:${t.id}`, layer, km: from?.km, bearingDeg: from?.deg };
      }),
  );
  return targets.sort((a, b) => (qth ? (a.km as number) - (b.km as number) : b.lastSeenMs - a.lastSeenMs));
}

export const formatKm = (km: number) => `${km.toFixed(km < 10 ? 1 : 0)} km`;
export const formatBearing = (deg: number) => `${String(Math.round(deg) % 360).padStart(3, "0")}°`;

/** `m:ss`, or `h:mm:ss`. */
export function formatDuration(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  const pad = (n: number) => String(n).padStart(2, "0");
  const h = Math.floor(s / 3600);
  return h > 0 ? `${h}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}` : `${Math.floor(s / 60)}:${pad(s % 60)}`;
}

/** Why an IQ recording ended on its own, when it just did. */
export function recordingFailure(wasActive: boolean, active: boolean, last?: SourceRecordingInfo | null): string | null {
  return wasActive && !active ? (last?.endReason ?? null) : null;
}
