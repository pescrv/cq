import { useEffect, useRef, useState } from "react";
import type { MouseEvent } from "react";
import type { ConnectionState, SFFT } from "../bridge/types";
import {
  SPECTRUM_AXIS_HEIGHT,
  SPECTRUM_LEFT_PAD,
  SPECTRUM_TOP_PAD,
  canvasPointToFreqDb,
  computeSpectrumLayout,
  dbToLutIndex,
  formatAxisFreqMhz,
  formatCursorFreqMhz,
  frequencyToX,
  normalizeDb,
} from "../lib/signal";
import {
  SYNC_RATE_PRESETS,
  type SyncRateHz,
} from "../lib/syncLoop";
import {
  WATERFALL_COLORMAPS,
  WATERFALL_RANGE_PRESETS,
  getWaterfallLut,
  getWaterfallRangePreset,
  loadWaterfallPrefs,
  saveWaterfallPrefs,
  validateDbRange,
  type WaterfallColormapId,
  type WaterfallPreferences,
  type WaterfallRangePresetId,
} from "../lib/waterfallPresets";
import { WaterfallFpsEstimator, formatFpsLabel } from "../lib/waterfallStats";

export interface SpectrumWaterfallProps {
  sfft: SFFT | null;
  connectionState: ConnectionState;
  frameCount: number;
  simulated?: boolean;
  vfoOffsetHz?: number;
  vfoBandwidthHz?: number;
  syncRateHz?: SyncRateHz;
  onSyncRateChange?: (rateHz: SyncRateHz) => void;
  onFrozenChange?: (frozen: boolean) => void;
  onTune: (freqHz: number) => void;
}

/**
 * High-DPI HTML5 Canvas rendering live `SFFT` frames:
 * - Upper pane: dBFS spectrum trace with grid & axis labels
 * - Lower pane: rolling color-mapped waterfall ImageData buffer
 * - Click-to-tune callback invoking `onTune(freqHz)`
 */
export default function SpectrumWaterfall({
  sfft,
  connectionState,
  frameCount,
  simulated = false,
  vfoOffsetHz = 0,
  vfoBandwidthHz = 0,
  syncRateHz,
  onSyncRateChange,
  onFrozenChange,
  onTune,
}: SpectrumWaterfallProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wfCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const lastSfftRef = useRef<SFFT | null>(null);
  const fpsEstimatorRef = useRef<WaterfallFpsEstimator>(new WaterfallFpsEstimator());

  const [size, setSize] = useState({ width: 960, height: 340 });
  const [cursor, setCursor] = useState<{ freqHz: number; db: number | null } | null>(null);
  const [prefs, setPrefs] = useState<WaterfallPreferences>(() => loadWaterfallPrefs());
  const [isFrozen, setIsFrozen] = useState(false);
  const [frozenSfft, setFrozenSfft] = useState<SFFT | null>(null);
  const [fps, setFps] = useState<number | null>(null);
  const [clearNonce, setClearNonce] = useState(0);

  const isConnected = connectionState === "connected";
  const displaySfft = isFrozen && frozenSfft ? frozenSfft : sfft;
  const activePreset = getWaterfallRangePreset(prefs.rangePreset);
  const activeLut = getWaterfallLut(prefs.colormap);

  const handleToggleFreeze = () => {
    setIsFrozen((prev) => {
      if (!prev) {
        setFrozenSfft(sfft);
        return true;
      }
      setFrozenSfft(null);
      return false;
    });
  };

  const handleClearWaterfall = () => {
    if (wfCanvasRef.current) {
      const wfCtx = wfCanvasRef.current.getContext("2d");
      if (wfCtx) {
        wfCtx.clearRect(0, 0, wfCanvasRef.current.width, wfCanvasRef.current.height);
      }
    }
    lastSfftRef.current = null;
    fpsEstimatorRef.current.reset();
    setFps(null);
    setClearNonce((n) => n + 1);
  };

  const handleColormapChange = (colormap: WaterfallColormapId) => {
    setPrefs((prev) => {
      const next: WaterfallPreferences = { ...prev, colormap };
      saveWaterfallPrefs(next);
      return next;
    });
  };

  const handleRangePresetChange = (rangePreset: WaterfallRangePresetId) => {
    setPrefs((prev) => {
      const next: WaterfallPreferences = { ...prev, rangePreset };
      saveWaterfallPrefs(next);
      return next;
    });
  };

  // Track responsive container size for high-DPI canvas scaling
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const w = Math.max(320, Math.floor(entry.contentRect.width));
      const h = Math.max(220, Math.floor(entry.contentRect.height));
      setSize((prev) => (prev.width === w && prev.height === h ? prev : { width: w, height: h }));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Notify parent when frozen state changes (so live SYNC polling pauses while frozen)
  useEffect(() => {
    onFrozenChange?.(isFrozen);
  }, [isFrozen, onFrozenChange]);

  // Clear waterfall buffer and reset live FPS/freeze state when disconnected
  useEffect(() => {
    if (!isConnected) {
      if (wfCanvasRef.current) {
        const wfCtx = wfCanvasRef.current.getContext("2d");
        if (wfCtx) {
          wfCtx.clearRect(0, 0, wfCanvasRef.current.width, wfCanvasRef.current.height);
        }
      }
      lastSfftRef.current = null;
      fpsEstimatorRef.current.reset();
      setFps(null);
      setIsFrozen(false);
      setFrozenSfft(null);
    }
  }, [isConnected]);

  // Track incoming SFFT frame rate using monotonic timestamps
  useEffect(() => {
    if (!isConnected || !sfft) return;
    fpsEstimatorRef.current.recordFrame(performance.now());
    setFps(fpsEstimatorRef.current.estimateFps());
  }, [isConnected, sfft]);

  // Render live SFFT frame into offscreen rolling waterfall buffer + main HiDPI canvas
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const width = size.width;
    const height = size.height;

    if (canvas.width !== Math.floor(width * dpr) || canvas.height !== Math.floor(height * dpr)) {
      canvas.width = Math.floor(width * dpr);
      canvas.height = Math.floor(height * dpr);
    }

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = "#0b0d10";
    ctx.fillRect(0, 0, width, height);

    const { plotW, specH, wfTop, wfH } = computeSpectrumLayout(width, height);

    // Subtle grid backdrop even before frames arrive
    ctx.strokeStyle = "#1a2029";
    ctx.lineWidth = 1;
    const gridRows = 4;
    for (let i = 0; i <= gridRows; i += 1) {
      const y = SPECTRUM_TOP_PAD + (specH / gridRows) * i;
      ctx.beginPath();
      ctx.moveTo(SPECTRUM_LEFT_PAD, y);
      ctx.lineTo(SPECTRUM_LEFT_PAD + plotW, y);
      ctx.stroke();
    }

    if (
      !displaySfft ||
      !Number.isFinite(displaySfft.centerFreqHz) ||
      !Number.isFinite(displaySfft.sampleRateHz) ||
      displaySfft.sampleRateHz <= 0 ||
      !Number.isFinite(displaySfft.minDb) ||
      !Number.isFinite(displaySfft.maxDb)
    ) {
      return;
    }

    const validatedRange =
      validateDbRange(activePreset.minDb, activePreset.maxDb) ??
      validateDbRange(displaySfft.minDb, displaySfft.maxDb) ?? {
        minDb: displaySfft.minDb,
        maxDb: Math.max(displaySfft.minDb + 1, displaySfft.maxDb),
      };
    const dbMin = validatedRange.minDb;
    const dbMax = validatedRange.maxDb;
    const dbSpan = dbMax - dbMin;
    const startFreq = displaySfft.centerFreqHz - displaySfft.sampleRateHz / 2;
    const endFreq = displaySfft.centerFreqHz + displaySfft.sampleRateHz / 2;

    // Roll offscreen waterfall ImageData buffer when a new SFFT frame arrives (unless frozen)
    let wfCanvas = wfCanvasRef.current;
    if (!wfCanvas) {
      wfCanvas = document.createElement("canvas");
      wfCanvasRef.current = wfCanvas;
    }
    const wfIntW = Math.max(1, Math.floor(plotW));
    const wfIntH = Math.max(1, Math.floor(wfH));
    if (wfCanvas.width !== wfIntW || wfCanvas.height !== wfIntH) {
      const prevW = wfCanvas.width;
      const prevH = wfCanvas.height;
      let snapshot: HTMLCanvasElement | null = null;
      if (prevW > 0 && prevH > 0) {
        snapshot = document.createElement("canvas");
        snapshot.width = prevW;
        snapshot.height = prevH;
        const sCtx = snapshot.getContext("2d");
        sCtx?.drawImage(wfCanvas, 0, 0);
      }
      wfCanvas.width = wfIntW;
      wfCanvas.height = wfIntH;
      const wfCtx = wfCanvas.getContext("2d");
      if (wfCtx && snapshot) {
        wfCtx.drawImage(snapshot, 0, 0, wfIntW, wfIntH);
      }
    }

    const wfCtx = wfCanvas.getContext("2d");
    if (wfCtx && !isFrozen && lastSfftRef.current !== displaySfft) {
      lastSfftRef.current = displaySfft;
      // Scroll existing rows down by 1px
      if (wfIntH > 1) {
        wfCtx.drawImage(wfCanvas, 0, 0, wfIntW, wfIntH - 1, 0, 1, wfIntW, wfIntH - 1);
      }

      const row = wfCtx.createImageData(wfIntW, 1);
      const data = row.data;
      const binCount = displaySfft.bins.length;
      if (binCount > 0) {
        for (let x = 0; x < wfIntW; x += 1) {
          const binIdx = Math.min(binCount - 1, Math.floor((x / wfIntW) * binCount));
          const val = displaySfft.bins[binIdx];
          const lutIdx = dbToLutIndex(val, dbMin, dbMax) * 3;
          const px = x * 4;
          data[px] = activeLut[lutIdx];
          data[px + 1] = activeLut[lutIdx + 1];
          data[px + 2] = activeLut[lutIdx + 2];
          data[px + 3] = 255;
        }
      }
      wfCtx.putImageData(row, 0, 0);
    }

    // dBFS axis labels
    ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.fillStyle = "#8b949e";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= gridRows; i += 1) {
      const y = SPECTRUM_TOP_PAD + (specH / gridRows) * i;
      const db = dbMax - (dbSpan / gridRows) * i;
      ctx.fillText(`${db.toFixed(0)}`, SPECTRUM_LEFT_PAD - 6, y);
    }

    // Vertical frequency grid + axis ticks
    const tickCount = 6;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= tickCount; i += 1) {
      const frac = i / tickCount;
      const x = SPECTRUM_LEFT_PAD + frac * plotW;
      ctx.strokeStyle = i === tickCount / 2 ? "#283545" : "#151a22";
      ctx.beginPath();
      ctx.moveTo(x, SPECTRUM_TOP_PAD);
      ctx.lineTo(x, SPECTRUM_TOP_PAD + specH);
      ctx.stroke();

      const freqHz = startFreq + frac * (endFreq - startFreq);
      ctx.fillStyle = i === tickCount / 2 ? "#e6edf3" : "#8b949e";
      if (i === 0) ctx.textAlign = "left";
      else if (i === tickCount) ctx.textAlign = "right";
      else ctx.textAlign = "center";
      ctx.fillText(formatAxisFreqMhz(freqHz), x, SPECTRUM_TOP_PAD + specH + SPECTRUM_AXIS_HEIGHT / 2);
    }

    // Active VFO passband overlay
    const vfoFreq = displaySfft.centerFreqHz + vfoOffsetHz;
    const vfoX = frequencyToX(vfoFreq, displaySfft.centerFreqHz, displaySfft.sampleRateHz, plotW);
    if (vfoX !== null) {
      if (vfoBandwidthHz > 0) {
        const bwPx = Math.max(2, (vfoBandwidthHz / displaySfft.sampleRateHz) * plotW);
        ctx.fillStyle = "rgba(94, 234, 212, 0.12)";
        ctx.fillRect(
          Math.max(SPECTRUM_LEFT_PAD, vfoX - bwPx / 2),
          SPECTRUM_TOP_PAD,
          Math.min(bwPx, plotW),
          specH,
        );
      }
      if (vfoX >= SPECTRUM_LEFT_PAD && vfoX <= SPECTRUM_LEFT_PAD + plotW) {
        ctx.strokeStyle = "rgba(94, 234, 212, 0.65)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(vfoX, SPECTRUM_TOP_PAD);
        ctx.lineTo(vfoX, SPECTRUM_TOP_PAD + specH);
        ctx.stroke();
      }
    }

    // Spectrum fill + crisp stroke
    const binCount = displaySfft.bins.length;
    if (binCount > 0) {
      ctx.beginPath();
      ctx.moveTo(SPECTRUM_LEFT_PAD, SPECTRUM_TOP_PAD + specH);
      for (let i = 0; i < binCount; i += 1) {
        const x = SPECTRUM_LEFT_PAD + (i / Math.max(1, binCount - 1)) * plotW;
        const norm = normalizeDb(displaySfft.bins[i], dbMin, dbMax);
        const y = SPECTRUM_TOP_PAD + specH - norm * specH;
        ctx.lineTo(x, y);
      }
      ctx.lineTo(SPECTRUM_LEFT_PAD + plotW, SPECTRUM_TOP_PAD + specH);
      ctx.closePath();
      ctx.fillStyle = "rgba(94, 234, 212, 0.11)";
      ctx.fill();

      ctx.beginPath();
      ctx.strokeStyle = "#5eead4";
      ctx.lineWidth = 1.4;
      for (let i = 0; i < binCount; i += 1) {
        const x = SPECTRUM_LEFT_PAD + (i / Math.max(1, binCount - 1)) * plotW;
        const norm = normalizeDb(displaySfft.bins[i], dbMin, dbMax);
        const y = SPECTRUM_TOP_PAD + specH - norm * specH;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
    }

    // Draw waterfall strip below frequency axis
    ctx.drawImage(wfCanvas, SPECTRUM_LEFT_PAD, wfTop, plotW, wfH);

    // Frame border between panes
    ctx.strokeStyle = "#252b35";
    ctx.lineWidth = 1;
    ctx.strokeRect(SPECTRUM_LEFT_PAD, SPECTRUM_TOP_PAD, plotW, specH);
    ctx.strokeRect(SPECTRUM_LEFT_PAD, wfTop, plotW, wfH);

    // Waterfall left label
    ctx.save();
    ctx.font = "9px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.fillStyle = "#8b949e";
    ctx.textAlign = "right";
    ctx.textBaseline = "top";
    ctx.fillText("dBFS", SPECTRUM_LEFT_PAD - 6, SPECTRUM_TOP_PAD + 2);
    ctx.fillText("WF", SPECTRUM_LEFT_PAD - 6, wfTop + 2);
    ctx.restore();
  }, [displaySfft, size, vfoOffsetHz, vfoBandwidthHz, activePreset.minDb, activePreset.maxDb, activeLut, isFrozen, clearNonce]);

  const computeFreqFromEvent = (e: MouseEvent<HTMLCanvasElement>): { freqHz: number; db: number | null } | null => {
    if (!displaySfft) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const effectiveRange = validateDbRange(activePreset.minDb, activePreset.maxDb);
    const effectiveSfft = effectiveRange
      ? { ...displaySfft, minDb: effectiveRange.minDb, maxDb: effectiveRange.maxDb }
      : displaySfft;
    return canvasPointToFreqDb(
      e.clientX - rect.left,
      e.clientY - rect.top,
      rect.width,
      rect.height,
      effectiveSfft,
    );
  };

  const handleMouseMove = (e: MouseEvent<HTMLCanvasElement>) => {
    setCursor(computeFreqFromEvent(e));
  };

  const handleClick = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!isConnected) return;
    const hit = computeFreqFromEvent(e);
    if (hit) onTune(hit.freqHz);
  };

  const spectrumAriaLabel = displaySfft
    ? `${simulated ? "SIMULATED " : ""}${isFrozen ? "Frozen" : "Live"} RF spectrum and waterfall centered at ${formatAxisFreqMhz(displaySfft.centerFreqHz)}, span ${(displaySfft.sampleRateHz / 1_000_000).toFixed(3)} MHz, ${displaySfft.binCount} FFT bins, ${frameCount} frames${vfoBandwidthHz > 0 ? `, VFO offset ${Math.round(vfoOffsetHz)} Hz with ${Math.round(vfoBandwidthHz)} Hz bandwidth` : ""}. Click to tune.`
    : isConnected
      ? "RF spectrum and waterfall connected, awaiting live SFFT frames"
      : "RF spectrum and waterfall offline, awaiting connection to cq-sentinel serve";

  const cursorLabel = cursor
    ? `${formatCursorFreqMhz(cursor.freqHz)}${cursor.db !== null ? ` · ${cursor.db.toFixed(1)} dBFS` : ""}`
    : "— MHz · — dBFS";

  const fpsLabel = formatFpsLabel(fps);

  return (
    <section className="panel panel-spectrum">
      <div className="panel-header">
        <span className="panel-header-title">
          <span>Spectrum / Waterfall</span>
          {simulated && <span className="badge badge-simulated">SIMULATED</span>}
        </span>
        <div className="panel-header-actions">
          <div className="spectrum-controls">
            <button
              type="button"
              className={`btn btn-xs${isFrozen ? " spectrum-btn-active" : ""}`}
              aria-pressed={isFrozen}
              disabled={!isConnected || !displaySfft}
              onClick={handleToggleFreeze}
              title={
                isFrozen
                  ? "Resume scrolling waterfall"
                  : "Freeze waterfall to inspect a signal while keeping cursor readout live"
              }
            >
              {isFrozen ? "Resume" : "Freeze"}
            </button>
            <button
              type="button"
              className="btn btn-xs"
              disabled={!isConnected}
              onClick={handleClearWaterfall}
              title="Clear waterfall history and reset FPS readout"
            >
              Clear
            </button>
            <span
              className="badge badge-metric spectrum-fps-badge"
              title="Rolling live SFFT frame rate"
              aria-label={`Waterfall frame rate: ${fpsLabel}`}
            >
              {fpsLabel}
            </span>
            {syncRateHz !== undefined && onSyncRateChange && (
              <select
                className="select-mono spectrum-select"
                aria-label="Live SYNC refresh rate"
                title="Live SYNC polling rate for continuous SFFT + SMTR updates"
                value={syncRateHz}
                onChange={(e) => onSyncRateChange(Number(e.target.value) as SyncRateHz)}
              >
                {SYNC_RATE_PRESETS.map((preset) => (
                  <option key={preset.rateHz} value={preset.rateHz}>
                    {preset.rateHz === 0 ? "SYNC Off" : preset.label}
                  </option>
                ))}
              </select>
            )}
            <select
              className="select-mono spectrum-select"
              aria-label="Waterfall colormap"
              value={prefs.colormap}
              onChange={(e) => handleColormapChange(e.target.value as WaterfallColormapId)}
            >
              {WATERFALL_COLORMAPS.map((cm) => (
                <option key={cm.id} value={cm.id}>
                  {cm.label}
                </option>
              ))}
            </select>
            <select
              className="select-mono spectrum-select"
              aria-label="Waterfall dynamic range preset"
              value={prefs.rangePreset}
              onChange={(e) =>
                handleRangePresetChange(e.target.value as WaterfallRangePresetId)
              }
            >
              {WATERFALL_RANGE_PRESETS.map((preset) => (
                <option key={preset.id} value={preset.id}>
                  {preset.label}
                </option>
              ))}
            </select>
          </div>
          <span className="mono muted spectrum-header-meta">
            <span
              className={`spectrum-cursor-readout${cursor ? "" : " spectrum-cursor-idle"}`}
              aria-live="off"
            >
              {cursorLabel}
            </span>
            <span className="spectrum-meta-sep" aria-hidden="true">|</span>
            <span className="spectrum-stream-meta">
              {displaySfft
                ? `${displaySfft.binCount} bins · ${(displaySfft.sampleRateHz / 1_000_000).toFixed(3)} MSPS · frames: ${frameCount}${isFrozen ? " · frozen" : ""}`
                : isConnected
                  ? "connected · awaiting SFFT frames"
                  : "offline · no live SFFT stream"}
            </span>
          </span>
        </div>
      </div>

      <div ref={containerRef} className="spectrum-stage">
        <canvas
          ref={canvasRef}
          className={`spectrum-canvas${displaySfft && isConnected ? " spectrum-canvas-interactive" : ""}`}
          role="img"
          aria-label={spectrumAriaLabel}
          onMouseMove={handleMouseMove}
          onMouseLeave={() => setCursor(null)}
          onClick={handleClick}
          title={displaySfft ? "Click anywhere on the spectrum or waterfall to tune" : undefined}
        />

        {(!isConnected || !displaySfft) && (
          <div className="spectrum-empty">
            <p className="offline-title">
              {isConnected
                ? "Connected — awaiting live SFFT binary frames"
                : "Offline — disconnected from cq-sentinel serve"}
            </p>
            <p className="muted">
              No fake or simulated waterfall pixels are rendered. Start the daemon and click{" "}
              <code>source.start</code> to stream real FFT bins.
            </p>
            <p className="muted mono">
              cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1
              --rigctl-port 4532 --device rtl_tcp://127.0.0.1:1234 --json
            </p>
          </div>
        )}
      </div>
    </section>
  );
}
