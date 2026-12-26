import { useEffect, useRef, useState } from "react";
import type { SMTR } from "../bridge/types";
import {
  S_METER_MAX_DBFS,
  S_METER_MIN_DBFS,
  dbToPercent,
  dbToSUnit,
  formatDbfs,
  stepPeakHoldDb,
} from "../lib/signal";

export interface SMeterProps {
  smtr: SMTR | null;
  squelchEnabled?: boolean;
  squelchLevelDb?: number;
}

/**
 * Crisp linear/dBFS signal meter bound directly to live `SMTR` frames.
 * Includes peak-hold indicator and squelch threshold marker.
 */
export default function SMeter({
  smtr,
  squelchEnabled = false,
  squelchLevelDb = -60,
}: SMeterProps) {
  const [peakHoldDb, setPeakHoldDb] = useState<number | null>(null);
  const peakRef = useRef<number | null>(null);

  useEffect(() => {
    if (!smtr || !Number.isFinite(smtr.rmsDbfs)) return;
    if (peakRef.current === null || smtr.rmsDbfs >= peakRef.current) {
      peakRef.current = smtr.rmsDbfs;
      setPeakHoldDb(smtr.rmsDbfs);
    }
  }, [smtr]);

  useEffect(() => {
    if (peakRef.current === null) return;
    const timer = setInterval(() => {
      if (peakRef.current === null) return;
      const next = stepPeakHoldDb(peakRef.current, smtr?.rmsDbfs);
      if (next === null) return;
      peakRef.current = next;
      setPeakHoldDb(next);
    }, 150);
    return () => clearInterval(timer);
  }, [smtr]);

  const rmsPct = smtr ? dbToPercent(smtr.rmsDbfs) : 0;
  const peakPct = peakHoldDb !== null ? dbToPercent(peakHoldDb) : 0;
  const sqlPct = dbToPercent(squelchLevelDb);
  const isOverSquelch = Boolean(smtr && Number.isFinite(smtr.rmsDbfs) && smtr.rmsDbfs >= squelchLevelDb);
  const isClipping = Boolean(smtr && Number.isFinite(smtr.clipRatio) && smtr.clipRatio > 0.001);
  const ariaValueNow = smtr && Number.isFinite(smtr.rmsDbfs) ? smtr.rmsDbfs : S_METER_MIN_DBFS;

  return (
    <div className="smeter" aria-label="RF Signal Meter">
      <div className="smeter-head">
        <span className="smeter-label">S-METER</span>
        <span className="mono smeter-value">
          {smtr ? (
            <>
              <strong>{formatDbfs(smtr.rmsDbfs)}</strong>{" "}
              <span className="muted">({dbToSUnit(smtr.rmsDbfs)})</span>
            </>
          ) : (
            <span className="muted">awaiting SMTR</span>
          )}
        </span>
      </div>

      <div
        className="smeter-track"
        role="meter"
        aria-label="RF signal strength in dBFS"
        aria-valuemin={S_METER_MIN_DBFS}
        aria-valuemax={S_METER_MAX_DBFS}
        aria-valuenow={ariaValueNow}
        aria-valuetext={smtr ? `${formatDbfs(smtr.rmsDbfs)} (${dbToSUnit(smtr.rmsDbfs)})` : "awaiting SMTR"}
      >
        <div
          className={`smeter-fill${isClipping ? " smeter-fill-clip" : isOverSquelch ? " smeter-fill-hot" : ""}`}
          style={{ width: `${rmsPct}%` }}
        />
        {peakHoldDb !== null && (
          <div className="smeter-peak" style={{ left: `${peakPct}%` }} title={`Peak hold: ${formatDbfs(peakHoldDb)}`} />
        )}
        <div
          className={`smeter-squelch${squelchEnabled ? " smeter-squelch-on" : ""}`}
          style={{ left: `${sqlPct}%` }}
          title={`Squelch: ${formatDbfs(squelchLevelDb)} (${squelchEnabled ? "enabled" : "disabled"})`}
        />
      </div>

      <div className="smeter-scale mono muted">
        <span>-120</span>
        <span>-90</span>
        <span>-73 S9</span>
        <span>-53 +20</span>
        <span>-33 +40</span>
        <span>0 dBFS</span>
      </div>

      <dl className="metrics smeter-metrics">
        <div>
          <dt>VFO SNR</dt>
          <dd className="mono">
            {smtr && Number.isFinite(smtr.vfoSnrDb) ? `${smtr.vfoSnrDb.toFixed(1)} dB` : "— dB"}
          </dd>
        </div>
        <div>
          <dt>Peak Mag</dt>
          <dd className="mono">
            {smtr && Number.isFinite(smtr.peakMag) ? smtr.peakMag.toFixed(3) : "—"}
          </dd>
        </div>
        <div>
          <dt>Clip Ratio</dt>
          <dd className={`mono${isClipping ? " text-danger" : ""}`}>
            {smtr && Number.isFinite(smtr.clipRatio)
              ? `${(smtr.clipRatio * 100).toFixed(2)}%`
              : "—"}
          </dd>
        </div>
        <div>
          <dt>Peak Hold</dt>
          <dd className="mono">{peakHoldDb !== null ? formatDbfs(peakHoldDb) : "—"}</dd>
        </div>
      </dl>
    </div>
  );
}
