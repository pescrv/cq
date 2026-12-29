import { useState, type ReactNode } from "react";
import type { DecoderStatus } from "../../bridge/types";
import { MORE, SATELLITE_MODULE, compatibility, tabOf } from "../../lib/activity";
import { describePayload, aprsComment } from "../../lib/describe";
import { formatKm } from "../../lib/field";
import { tr } from "../../lib/i18n";
import { distanceBearing } from "../../lib/qth";
import { TRACK_AGE, formatAge, type Track } from "../../lib/tracks";
import SatellitePanel from "../SatellitePanel";
import type { FieldShellProps } from "./FieldShell";
import { frequencyOf, moduleName } from "./names";

/** The tiles always on screen; the other services are behind "More". */
const FIRST = ["adsb", "ais", "aprs", SATELLITE_MODULE, "lora", "acars"];
const LORA_SF = [7, 8, 9, 10, 11, 12];
const LORA_BW_HZ = [31_250, 62_500, 125_000, 250_000, 500_000];

function trackDetail(module: string, t: Track): string {
  if (module === "adsb") {
    return [
      t.altitudeFt === undefined ? null : `${Math.round(t.altitudeFt)} ft`,
      t.speedKt === undefined ? null : `${Math.round(t.speedKt)} kt`,
    ]
      .filter(Boolean)
      .join(" · ");
  }
  if (module === "ais") {
    return [t.info, t.speedKt === undefined ? null : `${t.speedKt.toFixed(1)} kn`].filter(Boolean).join(" · ");
  }
  return t.info ? aprsComment(t.info) : "";
}

export default function FieldDecode(props: FieldShellProps & { release: ReactNode }) {
  const { engineState, tuner, history, qth, nowMs, connState } = props;
  const running = connState === "connected" && Boolean(engineState?.running);
  const decoders = engineState?.decoders ?? [];
  const [more, setMore] = useState(false);
  const module = tuner.view;

  const offered = [...FIRST, ...MORE.map((m) => m.module).filter((m) => !FIRST.includes(m))]
    .map((m) => decoders.find((d) => d.module === m))
    .filter((d): d is DecoderStatus => d !== undefined);
  // What is running or on screen is never hidden.
  const shown = offered.filter((d) => more || FIRST.includes(d.module) || d.enabled || d.module === module);

  const badge = (d: DecoderStatus) => {
    const state = engineState ? compatibility(d, engineState) : "retune";
    if (state === "on") return { text: `ON · ${d.messageCount ?? 0}`, kind: "ok" };
    if (state === "out-of-range") return { text: "OOR", kind: "off" };
    if (d.spreadingFactor !== undefined) return { text: `SF${d.spreadingFactor}`, kind: "off" };
    if (!running) return null;
    return { text: tr(state === "in-span" ? "field.inSpan" : "field.retune"), kind: "off" };
  };

  const decoder = decoders.find((d) => d.module === module);
  const heard = module ? history[module] : undefined;
  const tracked = module !== null && module in TRACK_AGE;
  const dropMs = running && module ? (TRACK_AGE[module]?.dropMs ?? Infinity) : Infinity;
  const tracks = tracked
    ? [...(heard?.tracks.values() ?? [])]
        .filter((t) => nowMs - t.lastSeenMs <= dropMs)
        .map((t) => ({
          t,
          km:
            qth && t.lat !== undefined && t.lon !== undefined
              ? distanceBearing(qth, { lat: t.lat, lon: t.lon }).km
              : undefined,
        }))
        .sort((a, b) => (a.km ?? Infinity) - (b.km ?? Infinity) || a.t.name.localeCompare(b.t.name))
    : [];
  const satellite = module !== null && tabOf(module) === "satellite";
  const sf = decoder?.spreadingFactor;
  const bw = decoder?.bandwidthHz;
  const loraHz = module ? frequencyOf(engineState, module) : undefined;

  return (
    <>
      <div className="f-col">
        {props.release}
        <div className="f-tiles">
          {shown.map((d) => {
            const hz = frequencyOf(engineState, d.module);
            const b = badge(d);
            return (
              <button
                key={d.module}
                type="button"
                className={`f-tile${d.enabled || d.module === module ? " f-tile-active" : ""}`}
                aria-pressed={d.enabled}
                disabled={props.busy || (!running && !history[d.module])}
                onClick={() => props.onDecoder(d.module)}
              >
                <span>
                  <span className="f-tile-name">{moduleName(d.module)}</span>
                  <span className="mono">{hz === undefined ? "—" : `${(hz / 1e6).toFixed(1)} MHz`}</span>
                </span>
                {b && <span className={`f-pill f-pill-${b.kind}`}>{b.text}</span>}
              </button>
            );
          })}
          {offered.length > FIRST.length && (
            <button type="button" className="f-tile" aria-expanded={more} onClick={() => setMore((v) => !v)}>
              <span className="f-tile-name">
                {tr("tab.more")} {more ? "▴" : "▾"}
              </span>
            </button>
          )}
        </div>
        {decoder?.enabled && sf !== undefined && bw !== undefined && loraHz !== undefined && (
          <div className="f-lora">
            <select
              className="f-select mono"
              aria-label="SF"
              value={sf}
              disabled={props.busy}
              onChange={(e) =>
                props.onSetLora(decoder.instance, { spreadingFactor: Number(e.target.value), bandwidthHz: bw }, loraHz)
              }
            >
              {LORA_SF.map((v) => (
                <option key={v} value={v}>
                  SF{v}
                </option>
              ))}
            </select>
            <select
              className="f-select mono"
              aria-label="BW"
              value={bw}
              disabled={props.busy}
              onChange={(e) =>
                props.onSetLora(decoder.instance, { spreadingFactor: sf, bandwidthHz: Number(e.target.value) }, loraHz)
              }
            >
              {LORA_BW_HZ.map((v) => (
                <option key={v} value={v}>
                  {v / 1000} kHz
                </option>
              ))}
            </select>
          </div>
        )}
      </div>

      <div className="f-col">
        {satellite && (
          <>
            <SatellitePanel
              qth={qth}
              nowMs={nowMs}
              busy={props.busy}
              fetchReport={props.fetchPasses}
              onTune={() => {
                if (!decoder?.enabled && running) props.onDecoder(module);
              }}
              onSetQth={props.onOpenSettings}
              hitPx={48}
            />
            <div className="f-imagery">{props.imagery}</div>
          </>
        )}
        {module !== null && !satellite && (
          <section className="f-card f-feed">
            <header>
              <span>
                {moduleName(module)} · {tracked ? tracks.length : (heard?.events.length ?? 0)}
              </span>
              {decoder?.enabled && (
                <span className="mono">
                  {decoder.messageCount ?? 0} msg · {decoder.droppedBlocks ?? 0} {tr("field.drops")}
                </span>
              )}
            </header>
            <div className="f-list">
              {tracked
                ? tracks.map(({ t, km }) => (
                    <div key={t.id} className={`f-item f-item-track${nowMs - t.lastSeenMs > TRACK_AGE[module].fadeMs ? " f-stale" : ""}`}>
                      <strong>{t.name}</strong>
                      <span>{trackDetail(module, t)}</span>
                      <span>{km === undefined ? "" : formatKm(km)}</span>
                      <span>{formatAge(nowMs - t.lastSeenMs)}</span>
                    </div>
                  ))
                : heard?.events.map((ev) => (
                    <div key={ev.id} className="f-item f-item-message">
                      <span className="muted">{new Date(ev.timestampMs).toISOString().slice(11, 19)}</span>
                      <span>{describePayload(module, ev.payload) ?? ev.message}</span>
                    </div>
                  ))}
              {(tracked ? tracks.length : (heard?.events.length ?? 0)) === 0 && (
                <div className="f-item muted">{tr(decoder?.enabled && running ? "field.nothingYet" : "view.notListening")}</div>
              )}
            </div>
          </section>
        )}
      </div>
    </>
  );
}
