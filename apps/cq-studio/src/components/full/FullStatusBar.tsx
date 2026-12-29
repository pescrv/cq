import type { BridgeRemoteState, SFFT, SMTR } from "../../bridge/types";
import {
  computeSpectrumMetrics,
  formatBinWidth,
  formatSampleRateMsps,
  totalDrops,
} from "../../lib/inspector";
import { latLonToGrid, type Qth } from "../../lib/qth";
import { tr } from "../../lib/i18n";

export interface FullStatusBarProps {
  qth: Qth | null;
  sfft: SFFT | null;
  smtr: SMTR | null;
  engineState: BridgeRemoteState | null;
  bytesPerSec: number;
  pingRttMs: number | null;
  connected: boolean;
}

/** 26 px instrument StatusBar for the Full desktop level. */
export default function FullStatusBar({
  qth,
  sfft,
  smtr,
  engineState,
  bytesPerSec,
  pingRttMs,
  connected,
}: FullStatusBarProps) {
  const { peakDbfs, floorDbfs, binWidthHz } = computeSpectrumMetrics(sfft);
  const snrDb = smtr && Number.isFinite(smtr.vfoSnrDb) ? smtr.vfoSnrDb : null;
  const clipping = Boolean(smtr && smtr.clipRatio > 0);
  const drops = totalDrops(engineState?.live);
  const rigctl = engineState?.rigctl;
  const kbps = connected && bytesPerSec > 0 ? `${(bytesPerSec / 1024).toFixed(1)} KB/s` : "—";
  const rtt = connected && pingRttMs !== null ? `${pingRttMs} ms` : "—";

  return (
    <footer className="full-statusbar mono" aria-label={tr("status.bar")}>
      <span className="sb-item">
        <span className="sb-k">QTH</span> {qth ? latLonToGrid(qth.lat, qth.lon) : "—"}
      </span>
      <span className="sb-sep" />
      <span className="sb-item">
        <span className="sb-k">{tr("status.peak")}</span>{" "}
        {peakDbfs !== null ? `${peakDbfs.toFixed(1)} dBFS` : "—"}
      </span>
      <span className="sb-item">
        <span className="sb-k">{tr("status.floor")}</span>{" "}
        {floorDbfs !== null ? `${floorDbfs.toFixed(1)} dBFS` : "—"}
      </span>
      <span className="sb-item">
        <span className="sb-k">{tr("status.snr")}</span>{" "}
        {snrDb !== null ? `${snrDb.toFixed(1)} dB` : "—"}
      </span>
      <span className={`sb-led${clipping ? " sb-led-clip" : ""}`}>
        <span className="sb-dot" />
        {tr("status.clip")}
      </span>
      <span className="sb-sep" />
      <span className="sb-item">{formatBinWidth(binWidthHz)}</span>
      <span className="sb-item">{formatSampleRateMsps(sfft?.sampleRateHz ?? engineState?.sampleRate)}</span>
      <span className="sb-spacer" />
      <span className="sb-item">{kbps}</span>
      <span className="sb-item">
        <span className="sb-k">{tr("status.rtt")}</span> {rtt}
      </span>
      <span className={`sb-item${drops > 0 ? " sb-warn" : ""}`}>
        <span className="sb-k">{tr("status.drops")}</span> {drops}
      </span>
      <span className={`sb-badge${rigctl?.listening ? " sb-badge-ok" : ""}`}>
        rigctl {rigctl?.listening ? `:${rigctl.port ?? 4532}` : tr("dock.off")}
      </span>
    </footer>
  );
}
