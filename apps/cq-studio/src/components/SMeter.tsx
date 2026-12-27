import { useEffect, useRef, useState } from "react";
import type { SMTR } from "../bridge/types";
import { dbToPercent, dbToSUnit, formatDbfs } from "../lib/signal";
import {
  DEFAULT_SMETER_DECAY_MODE,
  getSMeterDecayProfile,
  stepPeakHoldWithProfile,
} from "../lib/smeter";
import { tr } from "../lib/i18n";

export interface SMeterProps {
  smtr: SMTR | null;
  squelchEnabled?: boolean;
  squelchLevelDb?: number;
}

/** Signal bar bound to live `SMTR` frames, with peak hold and the squelch threshold. */
export default function SMeter({ smtr, squelchEnabled = false, squelchLevelDb = -60 }: SMeterProps) {
  const [peakHoldDb, setPeakHoldDb] = useState<number | null>(null);
  const peakRef = useRef<number | null>(null);
  const smtrRef = useRef<SMTR | null>(smtr);
  smtrRef.current = smtr;
  const decay = getSMeterDecayProfile(DEFAULT_SMETER_DECAY_MODE);

  useEffect(() => {
    if (!smtr) {
      peakRef.current = null;
      setPeakHoldDb(null);
      return;
    }
    if (!Number.isFinite(smtr.rmsDbfs)) return;
    if (peakRef.current === null || smtr.rmsDbfs >= peakRef.current) {
      peakRef.current = smtr.rmsDbfs;
      setPeakHoldDb(smtr.rmsDbfs);
    }
  }, [smtr]);

  useEffect(() => {
    const timer = setInterval(() => {
      if (peakRef.current === null) return;
      const next = stepPeakHoldWithProfile(peakRef.current, smtrRef.current?.rmsDbfs, decay.id);
      if (next === null || next === peakRef.current) return;
      peakRef.current = next;
      setPeakHoldDb(next);
    }, decay.tickIntervalMs);
    return () => clearInterval(timer);
  }, [decay.id, decay.tickIntervalMs]);

  const level = smtr && Number.isFinite(smtr.rmsDbfs) ? smtr.rmsDbfs : null;
  const isOverSquelch = level !== null && level >= squelchLevelDb;
  const isClipping = Boolean(smtr && Number.isFinite(smtr.clipRatio) && smtr.clipRatio > 0.001);
  const text = level === null ? "—" : `${dbToSUnit(level)} · ${formatDbfs(level)}`;

  return (
    <div className="smeter">
      <div
        className="smeter-track"
        role="meter"
        aria-label={tr("smeter.label")}
        aria-valuemin={-120}
        aria-valuemax={0}
        aria-valuenow={level ?? -120}
        aria-valuetext={text}
      >
        <div
          className={`smeter-fill${isClipping ? " smeter-fill-clip" : isOverSquelch ? " smeter-fill-hot" : ""}`}
          style={{ width: `${level === null ? 0 : dbToPercent(level)}%` }}
        />
        {peakHoldDb !== null && <div className="smeter-peak" style={{ left: `${dbToPercent(peakHoldDb)}%` }} />}
        {squelchEnabled && (
          <div className="smeter-squelch" style={{ left: `${dbToPercent(squelchLevelDb)}%` }} />
        )}
      </div>
      <div className="smeter-readout mono">
        <span>{text}</span>
        {isClipping && <span className="text-danger">CLIP</span>}
        {smtr && Number.isFinite(smtr.vfoSnrDb) && <span className="muted">SNR {smtr.vfoSnrDb.toFixed(0)} dB</span>}
      </div>
    </div>
  );
}
