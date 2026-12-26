import { useEffect, useRef, useState } from "react";
import type { SMTR } from "../bridge/types";

export interface SMeterProps {
  smtr: SMTR | null;
  squelchEnabled?: boolean;
  squelchLevelDb?: number;
}

const MIN_DBFS = -120;
const MAX_DBFS = 0;

function dbToPercent(db: number): number {
  if (!Number.isFinite(db)) return 0;
  return Math.min(100, Math.max(0, ((db - MIN_DBFS) / (MAX_DBFS - MIN_DBFS)) * 100));
}

function dbToSUnit(db: number): string {
  if (!Number.isFinite(db)) return "—";
  if (db >= -73) {
    const over = Math.round(db - -73);
    return over > 0 ? `S9+${over}` : "S9";
  }
  const s = Math.max(1, Math.min(9, Math.round((db + 127) / 6)));
  return `S${s}`;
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
      const next = Math.max(MIN_DBFS, peakRef.current - 0.8);
      if (smtr && next < smtr.rmsDbfs) {
        peakRef.current = smtr.rmsDbfs;
      } else {
        peakRef.current = next;
      }
      setPeakHoldDb(peakRef.current);
    }, 150);
    return () => clearInterval(timer);
  }, [smtr]);

  const rmsPct = smtr ? dbToPercent(smtr.rmsDbfs) : 0;
  const peakPct = peakHoldDb !== null ? dbToPercent(peakHoldDb) : 0;
  const sqlPct = dbToPercent(squelchLevelDb);
  const isOverSquelch = Boolean(smtr && smtr.rmsDbfs >= squelchLevelDb);
  const isClipping = Boolean(smtr && smtr.clipRatio > 0.001);

  return (
    <div className="smeter" aria-label="RF Signal Meter">
      <div className="smeter-head">
        <span className="smeter-label">S-METER</span>
        <span className="mono smeter-value">
          {smtr ? (
            <>
              <strong>{smtr.rmsDbfs.toFixed(1)} dBFS</strong>{" "}
              <span className="muted">({dbToSUnit(smtr.rmsDbfs)})</span>
            </>
          ) : (
            <span className="muted">awaiting SMTR</span>
          )}
        </span>
      </div>

      <div className="smeter-track" role="meter" aria-valuemin={MIN_DBFS} aria-valuemax={MAX_DBFS} aria-valuenow={smtr?.rmsDbfs ?? MIN_DBFS}>
        <div
          className={`smeter-fill${isClipping ? " smeter-fill-clip" : isOverSquelch ? " smeter-fill-hot" : ""}`}
          style={{ width: `${rmsPct}%` }}
        />
        {peakHoldDb !== null && (
          <div className="smeter-peak" style={{ left: `${peakPct}%` }} title={`Peak hold: ${peakHoldDb.toFixed(1)} dBFS`} />
        )}
        <div
          className={`smeter-squelch${squelchEnabled ? " smeter-squelch-on" : ""}`}
          style={{ left: `${sqlPct}%` }}
          title={`Squelch: ${squelchLevelDb.toFixed(1)} dBFS (${squelchEnabled ? "enabled" : "disabled"})`}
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
          <dd className="mono">{smtr ? `${smtr.vfoSnrDb.toFixed(1)} dB` : "— dB"}</dd>
        </div>
        <div>
          <dt>Peak Mag</dt>
          <dd className="mono">{smtr ? smtr.peakMag.toFixed(3) : "—"}</dd>
        </div>
        <div>
          <dt>Clip Ratio</dt>
          <dd className={`mono${isClipping ? " text-danger" : ""}`}>
            {smtr ? `${(smtr.clipRatio * 100).toFixed(2)}%` : "—"}
          </dd>
        </div>
        <div>
          <dt>Peak Hold</dt>
          <dd className="mono">{peakHoldDb !== null ? `${peakHoldDb.toFixed(1)} dBFS` : "—"}</dd>
        </div>
      </dl>
    </div>
  );
}
