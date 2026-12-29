import { useEffect, useRef, useState } from "react";
import type { MouseEvent, PointerEvent } from "react";
import type { ConnectionState, SFFT } from "../bridge/types";
import {
  SPECTRUM_AXIS_HEIGHT,
  SPECTRUM_LEFT_PAD,
  SPECTRUM_TOP_PAD,
  canvasPointToFreqDb,
  computeSpectrumLayout,
  dbToLutIndex,
  formatAxisFreqMhz,
  formatBinWidth,
  formatCursorFreqMhz,
  frequencyToX,
  normalizeDb,
} from "../lib/signal";
import { computeAutoDbRange } from "../lib/autoRange";
import {
  WATERFALL_COLORMAPS,
  WATERFALL_RANGE_PRESETS,
  getWaterfallLut,
  getWaterfallRangePreset,
  loadWaterfallPrefs,
  saveWaterfallPrefs,
  validateDbRange,
  type DbRange,
  type WaterfallColormapId,
  type WaterfallPreferences,
  type WaterfallRangePresetId,
} from "../lib/waterfallPresets";
import { tr } from "../lib/i18n";
import { clearRows, colorRow, pushRow, rowAt } from "../lib/waterfallHistory";

const DRAG_MIN_PX = 12;

export interface SpectrumWaterfallProps {
  sfft: SFFT | null;
  connectionState: ConnectionState;
  frameCount: number;
  simulated?: boolean;
  replay?: boolean;
  stopped?: boolean;
  vfoOffsetHz?: number;
  vfoBandwidthHz?: number;
  onAutoRange?: (range: DbRange) => void;
  onFrozenChange?: (frozen: boolean) => void;
  onTune: (freqHz: number) => void;
  /** A horizontal drag moves the centre by this much. Without it, drags do nothing. */
  onPan?: (deltaHz: number) => void;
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
  replay = false,
  stopped = false,
  vfoOffsetHz = 0,
  vfoBandwidthHz = 0,
  onAutoRange,
  onFrozenChange,
  onTune,
  onPan,
}: SpectrumWaterfallProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wfCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const lastSfftRef = useRef<SFFT | null>(null);

  const [size, setSize] = useState({ width: 960, height: 340 });
  const [cursor, setCursor] = useState<{ freqHz: number; db: number | null } | null>(null);
  const [prefs, setPrefs] = useState<WaterfallPreferences>(() => loadWaterfallPrefs());
  const [isFrozen, setIsFrozen] = useState(false);
  const [frozenSfft, setFrozenSfft] = useState<SFFT | null>(null);

  const isConnected = connectionState === "connected";
  const displaySfft = isFrozen && frozenSfft ? frozenSfft : sfft;
  const [autoRange, setAutoRange] = useState<DbRange | null>(null);
  const activeRange: DbRange = autoRange ?? getWaterfallRangePreset(prefs.rangePreset);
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

  const handleAutoRange = () => {
    const range = sfft ? computeAutoDbRange(sfft.bins) : null;
    if (!range) return;
    setAutoRange(range);
    onAutoRange?.(range);
  };

  const handleColormapChange = (colormap: WaterfallColormapId) => {
    setPrefs((prev) => {
      const next: WaterfallPreferences = { ...prev, colormap };
      saveWaterfallPrefs(next);
      return next;
    });
  };

  const handleRangePresetChange = (rangePreset: WaterfallRangePresetId) => {
    setAutoRange(null);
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
      // Zero while the Radio tab is hidden: keep the size, and with it the waterfall.
      if (!entry || entry.contentRect.width === 0) return;
      const w = Math.max(320, Math.floor(entry.contentRect.width));
      const h = Math.max(160, Math.floor(entry.contentRect.height));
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
      clearRows();
      setIsFrozen(false);
      setFrozenSfft(null);
      setAutoRange(null);
    }
  }, [isConnected]);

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
    // The background is the CSS --scope-bg, so the pixels stay transparent.
    ctx.clearRect(0, 0, width, height);

    const { plotW, specH, wfTop, wfH } = computeSpectrumLayout(width, height);

    // Subtle grid backdrop even before frames arrive
    ctx.strokeStyle = "#1c222c";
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
      validateDbRange(activeRange.minDb, activeRange.maxDb) ??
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
    const fresh = !wfCanvas;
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
    // Mounted anew by a level change: repaint what was on screen.
    if (wfCtx && fresh && rowAt(0)) {
      const image = wfCtx.createImageData(wfIntW, 1);
      for (let y = 0; y < wfIntH; y += 1) {
        const past = rowAt(y);
        if (!past) break;
        colorRow(past.bins, image.data, wfIntW, dbMin, dbMax, activeLut);
        wfCtx.putImageData(image, 0, y);
      }
      if (rowAt(0)?.bins === displaySfft.bins) lastSfftRef.current = displaySfft;
    }
    if (wfCtx && !isFrozen && lastSfftRef.current !== displaySfft) {
      lastSfftRef.current = displaySfft;
      pushRow(displaySfft.bins, performance.now());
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
    ctx.fillStyle = "#8d97a6";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= gridRows; i += 1) {
      const y = SPECTRUM_TOP_PAD + (specH / gridRows) * i;
      const db = dbMax - (dbSpan / gridRows) * i;
      ctx.fillText(`${db.toFixed(0)}`, SPECTRUM_LEFT_PAD - 6, y);
    }

    // Vertical frequency grid + axis ticks
    const tickCount = plotW < 480 ? 2 : plotW < 700 ? 4 : 6;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= tickCount; i += 1) {
      const frac = i / tickCount;
      const x = SPECTRUM_LEFT_PAD + frac * plotW;
      ctx.strokeStyle = i === tickCount / 2 ? "#364050" : "#171c25";
      ctx.beginPath();
      ctx.moveTo(x, SPECTRUM_TOP_PAD);
      ctx.lineTo(x, SPECTRUM_TOP_PAD + specH);
      ctx.stroke();

      const freqHz = startFreq + frac * (endFreq - startFreq);
      ctx.fillStyle = i === tickCount / 2 ? "#f0f2f5" : "#8d97a6";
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
        ctx.fillStyle = "rgba(56, 189, 248, 0.12)";
        ctx.fillRect(
          Math.max(SPECTRUM_LEFT_PAD, vfoX - bwPx / 2),
          SPECTRUM_TOP_PAD,
          Math.min(bwPx, plotW),
          specH,
        );
      }
      if (vfoX >= SPECTRUM_LEFT_PAD && vfoX <= SPECTRUM_LEFT_PAD + plotW) {
        ctx.strokeStyle = "rgba(56, 189, 248, 0.7)";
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
      ctx.fillStyle = "rgba(56, 189, 248, 0.11)";
      ctx.fill();

      ctx.beginPath();
      ctx.strokeStyle = "#38bdf8";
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
    ctx.strokeStyle = "#252c38";
    ctx.lineWidth = 1;
    ctx.strokeRect(SPECTRUM_LEFT_PAD, SPECTRUM_TOP_PAD, plotW, specH);
    ctx.strokeRect(SPECTRUM_LEFT_PAD, wfTop, plotW, wfH);

    // Waterfall left label
    ctx.save();
    ctx.font = "9px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.fillStyle = "#8d97a6";
    ctx.textAlign = "right";
    ctx.textBaseline = "top";
    ctx.fillText("WF", SPECTRUM_LEFT_PAD - 6, wfTop + 2);
    // Level axis title, reading bottom to top beside the tick values
    ctx.translate(9, SPECTRUM_TOP_PAD + specH / 2);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText("dBFS", 0, 0);
    ctx.restore();
  }, [displaySfft, size, vfoOffsetHz, vfoBandwidthHz, activeRange.minDb, activeRange.maxDb, activeLut, isFrozen]);

  const computeFreqFromEvent = (e: MouseEvent<HTMLCanvasElement>): { freqHz: number; db: number | null } | null => {
    if (!displaySfft) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const effectiveRange = validateDbRange(activeRange.minDb, activeRange.maxDb);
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

  /** Where a drag began; a drag is not also a tap. */
  const dragRef = useRef<{ x: number; moved: boolean } | null>(null);
  const handlePointerUp = (e: PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (!drag || !onPan || !isConnected || !displaySfft) return;
    const dx = e.clientX - drag.x;
    if (Math.abs(dx) < DRAG_MIN_PX) return;
    drag.moved = true;
    const { plotW } = computeSpectrumLayout(e.currentTarget.clientWidth, e.currentTarget.clientHeight);
    onPan((-dx / plotW) * displaySfft.sampleRateHz);
  };

  const handleClick = (e: MouseEvent<HTMLCanvasElement>) => {
    const dragged = dragRef.current?.moved;
    dragRef.current = null;
    if (!isConnected || dragged) return;
    const hit = computeFreqFromEvent(e);
    if (hit) onTune(hit.freqHz);
  };

  const binWidth =
    isConnected && displaySfft ? formatBinWidth(displaySfft.sampleRateHz, displaySfft.binCount) : null;

  const spectrumAriaLabel = displaySfft
    ? `${simulated ? `${tr("app.simulated")} ` : replay ? `${tr("app.recording")} ` : ""}${isFrozen ? `${tr("spectrum.frozen")}. ` : ""}${tr("spectrum.aria", {
        center: formatAxisFreqMhz(displaySfft.centerFreqHz),
        span: (displaySfft.sampleRateHz / 1_000_000).toFixed(3),
        frames: frameCount,
      })}`
    : tr(isConnected ? "spectrum.none" : "spectrum.disconnected");

  return (
    <section className="panel panel-spectrum">
      <div className="spectrum-toolbar">
        <button
          type="button"
          className={`btn btn-xs${isFrozen ? " spectrum-btn-active" : ""}`}
          aria-pressed={isFrozen}
          disabled={!isConnected || !displaySfft}
          onClick={handleToggleFreeze}
        >
          {tr(isFrozen ? "spectrum.resume" : "spectrum.freeze")}
        </button>
        <button type="button" className="btn btn-xs" disabled={!isConnected || !sfft} onClick={handleAutoRange}>
          {tr("spectrum.autoDb")}
        </button>
        <select
          className="select-mono spectrum-select"
          aria-label={tr("spectrum.colormap")}
          value={prefs.colormap}
          onChange={(e) => handleColormapChange(e.target.value as WaterfallColormapId)}
        >
          {WATERFALL_COLORMAPS.map((cm) => (
            <option key={cm.id} value={cm.id}>
              {cm.id === "classic" || cm.id === "grayscale" ? tr(`colormap.${cm.id}`) : cm.label}
            </option>
          ))}
        </select>
        <select
          className="select-mono spectrum-select"
          aria-label={tr("spectrum.range")}
          value={autoRange ? "auto" : prefs.rangePreset}
          onChange={(e) => handleRangePresetChange(e.target.value as WaterfallRangePresetId)}
        >
          {autoRange && (
            <option value="auto">{tr("spectrum.auto")}</option>
          )}
          {WATERFALL_RANGE_PRESETS.map((preset) => (
            <option key={preset.id} value={preset.id}>
              {tr(`range.${preset.id}`)}
            </option>
          ))}
        </select>
        {cursor && (
          <span className="mono spectrum-cursor-readout">
            {formatCursorFreqMhz(cursor.freqHz)}
            {cursor.db !== null ? ` · ${cursor.db.toFixed(1)} dBFS` : ""}
          </span>
        )}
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
          onPointerDown={(e) => {
            dragRef.current = { x: e.clientX, moved: false };
          }}
          onPointerUp={handlePointerUp}
        />

        {binWidth && <span className="mono spectrum-bin-width">{binWidth}</span>}

        {(!isConnected || !displaySfft) && (
          <div className="spectrum-empty">
            <p className="offline-title">{tr(stopped ? "spectrum.stopped" : isConnected ? "spectrum.none" : "spectrum.disconnected")}</p>
          </div>
        )}
      </div>
    </section>
  );
}
