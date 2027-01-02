import { useCallback, useEffect, useRef, useState } from "react";
import type { MouseEvent, PointerEvent, ReactNode } from "react";
import type { ConnectionState, SFFT } from "../bridge/types";
import {
  SPECTRUM_AXIS_HEIGHT,
  SPECTRUM_LEFT_PAD,
  SPECTRUM_TOP_PAD,
  canvasPointToFreqDb,
  computeSpectrumLayout,
  formatAxisFreqMhz,
  formatBinWidth,
  formatCursorFreqMhz,
  frequencyToX,
  normalizeDb,
} from "../lib/signal";
import {
  FULL_VIEW,
  clampView,
  clippedWaterfallRect,
  formatZoomLabel,
  normalizeWheelDelta,
  panWithOverflow,
  viewRange,
  wheelZoomFactor,
  zoomAt,
  type View,
} from "../lib/spectrumView";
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

import {
  DEFAULT_SPECTRUM_SMOOTHING,
  SPECTRUM_SMOOTHING_PRESETS,
  SpectrumSmoother,
  type SpectrumSmoothingPresetId,
} from "../lib/spectrumSmoothing";
import type { SpectrumStore } from "../lib/spectrumStore";

const DRAG_MIN_PX = 4;
const PAN_THROTTLE_MS = 35;
const PENDING_LO_SETTLE_MS = 550;
const MAX_PENDING_WF_ROWS = 4;

export interface SpectrumWaterfallProps {
  sfft: SFFT | null;
  store?: SpectrumStore;
  connectionState: ConnectionState;
  frameCount: number;
  simulated?: boolean;
  replay?: boolean;
  stopped?: boolean;
  /** Primary action shown inside the empty spectrum when the radio is stopped. */
  onStart?: () => void;
  /** Connection card shown centred inside the empty spectrum while offline. */
  offlineContent?: ReactNode;
  vfoOffsetHz?: number;
  vfoBandwidthHz?: number;
  onAutoRange?: (range: DbRange) => void;
  onFrozenChange?: (frozen: boolean) => void;
  onTune: (freqHz: number) => void;
  /** A horizontal drag moves the centre by this much. Without it, drags stay inside the zoomed span. */
  onPan?: (deltaHz: number) => void;
}

interface WfBuffers {
  wf: HTMLCanvasElement;
  row: ImageData | null;
  lut: Uint8Array | null;
  minDb: number;
  maxDb: number;
  last: SFFT | null;
}

function repaintWf(b: WfBuffers, minDb: number, maxDb: number, lut: Uint8Array) {
  const ctx = b.wf.getContext("2d");
  if (!ctx || !b.row) return;
  ctx.clearRect(0, 0, b.wf.width, b.wf.height);
  for (let y = 0; y < b.wf.height; y += 1) {
    const past = rowAt(y);
    if (!past) break;
    colorRow(past.bins, b.row.data, b.wf.width, minDb, maxDb, lut);
    ctx.putImageData(b.row, 0, y);
  }
}

/**
 * High-DPI HTML5 Canvas rendering live `SFFT` frames:
 * - Upper pane: dBFS spectrum trace with grid & axis labels
 * - Lower pane: rolling color-mapped waterfall ImageData buffer
 * - Smooth wheel zoom (cursor-anchored), grab-to-pan with optimistic shift, and click-to-tune
 */
export default function SpectrumWaterfall({
  sfft,
  store,
  connectionState,
  frameCount,
  simulated = false,
  replay = false,
  stopped = false,
  onStart,
  offlineContent,
  vfoOffsetHz = 0,
  vfoBandwidthHz = 0,
  onAutoRange,
  onFrozenChange,
  onTune,
  onPan,
}: SpectrumWaterfallProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wfBufRef = useRef<WfBuffers | null>(null);
  const smootherRef = useRef(new SpectrumSmoother());
  const smoothedCacheRef = useRef<{
    frame: SFFT | null;
    preset: SpectrumSmoothingPresetId;
    bins: Float32Array | null;
  }>({ frame: null, preset: DEFAULT_SPECTRUM_SMOOTHING, bins: null });
  const pendingRowsRef = useRef<SFFT[]>([]);
  const rafIdRef = useRef<number | null>(null);
  const dirtyRef = useRef(true);
  const drawRef = useRef<() => void>(() => {});
  const isFrozenRef = useRef(false);
  const liveSfftRef = useRef<SFFT | null>(sfft);
  liveSfftRef.current = store?.getLatestSfft() ?? sfft;

  const [size, setSize] = useState({ width: 960, height: 340 });
  const [cursor, setCursor] = useState<{ freqHz: number; db: number | null } | null>(null);
  const [prefs, setPrefs] = useState<WaterfallPreferences>(() => loadWaterfallPrefs());
  const [isFrozen, setIsFrozen] = useState(false);
  const [frozenSfft, setFrozenSfft] = useState<SFFT | null>(null);
  const [zoomView, setView] = useState<View>(FULL_VIEW);
  const [pendingLoHz, setPendingLoHz] = useState<number | null>(null);
  const [isPanning, setIsPanning] = useState(false);

  const isConnected = connectionState === "connected";
  const displaySfft = isFrozen && frozenSfft ? frozenSfft : sfft;
  isFrozenRef.current = isFrozen;
  const [autoRange, setAutoRange] = useState<DbRange | null>(null);
  const activeRange: DbRange = autoRange ?? getWaterfallRangePreset(prefs.rangePreset);
  const activeLut = getWaterfallLut(prefs.colormap);

  const view = displaySfft ? clampView(zoomView, displaySfft.sampleRateHz, displaySfft.bins.length) : FULL_VIEW;
  const effectiveCenterHz = displaySfft ? (pendingLoHz ?? displaySfft.centerFreqHz) : 0;
  const { loHz, hiHz } = displaySfft
    ? viewRange(effectiveCenterHz, displaySfft.sampleRateHz, view)
    : { loHz: 0, hiHz: 1 };

  const viewRef = useRef(view);
  viewRef.current = view;
  const effectiveCenterRef = useRef(effectiveCenterHz);
  effectiveCenterRef.current = effectiveCenterHz;
  const pendingLoRef = useRef<{ hz: number; at: number } | null>(null);
  const pendingTimerRef = useRef<number | null>(null);
  const lastPanRpcRef = useRef<{ hz: number; at: number }>({ hz: -1, at: 0 });
  const activeDragRef = useRef(false);

  const clearPendingLo = useCallback(() => {
    if (pendingTimerRef.current !== null) {
      window.clearTimeout(pendingTimerRef.current);
      pendingTimerRef.current = null;
    }
    pendingLoRef.current = null;
    setPendingLoHz(null);
  }, []);

  const requestLoPan = useCallback(
    (targetCenterHz: number, serverCenterHz: number, immediate: boolean) => {
      if (!onPan) return;
      const rounded = Math.max(0, Math.round(targetCenterHz));
      const now = performance.now();
      pendingLoRef.current = { hz: rounded, at: now };
      setPendingLoHz(rounded);

      if (pendingTimerRef.current !== null) window.clearTimeout(pendingTimerRef.current);
      pendingTimerRef.current = window.setTimeout(() => {
        if (!activeDragRef.current) {
          pendingLoRef.current = null;
          setPendingLoHz(null);
        }
        pendingTimerRef.current = null;
      }, PENDING_LO_SETTLE_MS);

      const last = lastPanRpcRef.current;
      if (immediate || (rounded !== last.hz && now - last.at >= PAN_THROTTLE_MS)) {
        lastPanRpcRef.current = { hz: rounded, at: now };
        onPan(rounded - serverCenterHz);
      }
    },
    [onPan],
  );

  useEffect(() => {
    if (!displaySfft || !pendingLoRef.current || activeDragRef.current) return;
    const tol = Math.max(250, displaySfft.sampleRateHz * 0.002);
    if (Math.abs(displaySfft.centerFreqHz - pendingLoRef.current.hz) <= tol) {
      clearPendingLo();
    }
  }, [displaySfft, clearPendingLo]);

  useEffect(() => () => {
    if (pendingTimerRef.current !== null) window.clearTimeout(pendingTimerRef.current);
  }, []);

  const handleToggleFreeze = () => {
    setIsFrozen((prev) => {
      if (!prev) {
        setFrozenSfft(store?.getLatestSfft() ?? sfft);
        pendingRowsRef.current.length = 0;
        return true;
      }
      setFrozenSfft(null);
      return false;
    });
  };

  const handleAutoRange = () => {
    const current = store?.getLatestSfft() ?? sfft;
    const range = current ? computeAutoDbRange(current.bins) : null;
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

  const handleSmoothingChange = (smoothing: SpectrumSmoothingPresetId) => {
    setPrefs((prev) => {
      const next: WaterfallPreferences = { ...prev, smoothing };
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

  // Clear waterfall buffer and reset live freeze/zoom state when disconnected
  useEffect(() => {
    if (!isConnected) {
      wfBufRef.current = null;
      smootherRef.current.reset();
      smoothedCacheRef.current = { frame: null, preset: DEFAULT_SPECTRUM_SMOOTHING, bins: null };
      pendingRowsRef.current.length = 0;
      clearRows();
      clearPendingLo();
      setIsFrozen(false);
      setFrozenSfft(null);
      setAutoRange(null);
      setView(FULL_VIEW);
    }
  }, [isConnected, clearPendingLo]);

  const scheduleDraw = useCallback(() => {
    dirtyRef.current = true;
    if (rafIdRef.current !== null) return;
    rafIdRef.current = window.requestAnimationFrame(() => {
      rafIdRef.current = null;
      if (!dirtyRef.current) return;
      dirtyRef.current = false;
      drawRef.current();
    });
  }, []);

  useEffect(() => () => {
    if (rafIdRef.current !== null) {
      window.cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
  }, []);

  // Subscribe directly to spectrumStore so 30-60 FPS frames never trigger React re-renders.
  useEffect(() => {
    if (!store) return;
    return store.subscribeSfft((frame) => {
      liveSfftRef.current = frame;
      if (isFrozenRef.current) return;
      const queue = pendingRowsRef.current;
      queue.push(frame);
      if (queue.length > MAX_PENDING_WF_ROWS) {
        queue.splice(0, queue.length - MAX_PENDING_WF_ROWS);
      }
      scheduleDraw();
    });
  }, [store, scheduleDraw]);

  // Build canvas draw callback invoked inside requestAnimationFrame.
  drawRef.current = () => {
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

    const activeSfft = isFrozen && frozenSfft ? frozenSfft : (store && sfft ? liveSfftRef.current : sfft);
    if (
      !activeSfft ||
      !Number.isFinite(activeSfft.centerFreqHz) ||
      !Number.isFinite(activeSfft.sampleRateHz) ||
      activeSfft.sampleRateHz <= 0 ||
      !Number.isFinite(activeSfft.minDb) ||
      !Number.isFinite(activeSfft.maxDb) ||
      activeSfft.bins.length === 0
    ) {
      return;
    }

    const validatedRange =
      validateDbRange(activeRange.minDb, activeRange.maxDb) ??
      validateDbRange(activeSfft.minDb, activeSfft.maxDb) ?? {
        minDb: activeSfft.minDb,
        maxDb: Math.max(activeSfft.minDb + 1, activeSfft.maxDb),
      };
    const dbMin = validatedRange.minDb;
    const dbMax = validatedRange.maxDb;
    const dbSpan = dbMax - dbMin;
    const rawBins = activeSfft.bins;
    const binHz = activeSfft.sampleRateHz / rawBins.length;
    const capLo = activeSfft.centerFreqHz - activeSfft.sampleRateHz / 2;
    const capHi = capLo + activeSfft.sampleRateHz;
    const activeView = clampView(zoomView, activeSfft.sampleRateHz, rawBins.length);
    const activeCenterHz = pendingLoHz ?? activeSfft.centerFreqHz;
    const { loHz: activeLoHz, hiHz: activeHiHz } = viewRange(activeCenterHz, activeSfft.sampleRateHz, activeView);
    const span = activeHiHz - activeLoHz;

    const b = (wfBufRef.current ??= {
      wf: document.createElement("canvas"),
      row: null,
      lut: null,
      minDb: 0,
      maxDb: 0,
      last: null,
    });

    const queue = pendingRowsRef.current;
    const toPush = queue.length > 0 ? queue.splice(0, MAX_PENDING_WF_ROWS) : [];
    const freshFallback = !isFrozen && toPush.length === 0 && b.last !== activeSfft;
    if (freshFallback) {
      toPush.push(activeSfft);
    }

    const rows = Math.max(1, Math.floor(wfH));
    const wfCtx = b.wf.getContext("2d");
    const needRepaint =
      b.wf.width !== rawBins.length ||
      b.wf.height !== rows ||
      b.lut !== activeLut ||
      b.minDb !== dbMin ||
      b.maxDb !== dbMax;
    if (wfCtx) {
      if (needRepaint) {
        for (const item of toPush) {
          if (rowAt(0)?.bins !== item.bins) pushRow(item.bins, performance.now());
          b.last = item;
        }
        b.wf.width = rawBins.length;
        b.wf.height = rows;
        b.row = wfCtx.createImageData(rawBins.length, 1);
        b.lut = activeLut;
        b.minDb = dbMin;
        b.maxDb = dbMax;
        repaintWf(b, dbMin, dbMax, activeLut);
      } else if (toPush.length > 0 && b.row) {
        for (const item of toPush) {
          if (item.bins.length !== rawBins.length) continue;
          if (rowAt(0)?.bins !== item.bins) pushRow(item.bins, performance.now());
          wfCtx.drawImage(b.wf, 0, 0, rawBins.length, rows - 1, 0, 1, rawBins.length, rows - 1);
          colorRow(item.bins, b.row.data, rawBins.length, dbMin, dbMax, activeLut);
          wfCtx.putImageData(b.row, 0, 0);
          b.last = item;
        }
      }
    }

    // Apply EMA smoothing to the top spectrum trace only when a new frame arrives
    // (or the smoothing preset changes); UI-only redraws reuse the cached buffer.
    const activePreset = prefs.smoothing ?? DEFAULT_SPECTRUM_SMOOTHING;
    let bins: Float32Array;
    if (isFrozen) {
      bins = rawBins;
    } else {
      const cache = smoothedCacheRef.current;
      if (cache.frame !== activeSfft || cache.preset !== activePreset || !cache.bins) {
        const nextBins = smootherRef.current.update(activeSfft, activePreset);
        cache.frame = activeSfft;
        cache.preset = activePreset;
        cache.bins = nextBins;
      }
      bins = cache.bins;
    }

    // Update refs for pointer/wheel handlers when driven directly by store.
    viewRef.current = activeView;
    effectiveCenterRef.current = activeCenterHz;
    const loHz = activeLoHz;
    const hiHz = activeHiHz;
    const effectiveCenterHz = activeCenterHz;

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

      const freqHz = loHz + frac * span;
      ctx.fillStyle = i === tickCount / 2 ? "#f0f2f5" : "#8d97a6";
      if (i === 0) ctx.textAlign = "left";
      else if (i === tickCount) ctx.textAlign = "right";
      else ctx.textAlign = "center";
      ctx.fillText(formatAxisFreqMhz(freqHz), x, SPECTRUM_TOP_PAD + specH + SPECTRUM_AXIS_HEIGHT / 2);
    }

    // Active VFO passband overlay
    const viewCenterHz = (loHz + hiHz) / 2;
    const vfoFreq = effectiveCenterHz + vfoOffsetHz;
    const vfoX = frequencyToX(vfoFreq, viewCenterHz, span, plotW);
    if (vfoX !== null) {
      if (vfoBandwidthHz > 0) {
        const bwPx = Math.max(2, (vfoBandwidthHz / span) * plotW);
        const left = Math.max(SPECTRUM_LEFT_PAD, vfoX - bwPx / 2);
        const right = Math.min(SPECTRUM_LEFT_PAD + plotW, vfoX + bwPx / 2);
        if (right > left) {
          ctx.fillStyle = "rgba(56, 189, 248, 0.12)";
          ctx.fillRect(left, SPECTRUM_TOP_PAD, right - left, specH);
        }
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

    // Spectrum fill + crisp stroke (clipped to plot area)
    const firstBin = Math.max(0, Math.floor((loHz - capLo) / binHz));
    const lastBin = Math.min(bins.length - 1, Math.ceil((hiHz - capLo) / binHz));
    if (lastBin >= firstBin) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(SPECTRUM_LEFT_PAD, SPECTRUM_TOP_PAD, plotW, specH);
      ctx.clip();

      const firstX = SPECTRUM_LEFT_PAD + ((capLo + firstBin * binHz - loHz) / span) * plotW;
      const lastX = SPECTRUM_LEFT_PAD + ((capLo + lastBin * binHz - loHz) / span) * plotW;
      ctx.beginPath();
      ctx.moveTo(firstX, SPECTRUM_TOP_PAD + specH);
      for (let i = firstBin; i <= lastBin; i += 1) {
        const x = SPECTRUM_LEFT_PAD + ((capLo + i * binHz - loHz) / span) * plotW;
        const norm = normalizeDb(bins[i], dbMin, dbMax);
        const y = SPECTRUM_TOP_PAD + specH - norm * specH;
        ctx.lineTo(x, y);
      }
      ctx.lineTo(lastX, SPECTRUM_TOP_PAD + specH);
      ctx.closePath();
      ctx.fillStyle = "rgba(56, 189, 248, 0.11)";
      ctx.fill();

      ctx.beginPath();
      ctx.strokeStyle = "#38bdf8";
      ctx.lineWidth = 1.4;
      for (let i = firstBin; i <= lastBin; i += 1) {
        const x = SPECTRUM_LEFT_PAD + ((capLo + i * binHz - loHz) / span) * plotW;
        const norm = normalizeDb(bins[i], dbMin, dbMax);
        const y = SPECTRUM_TOP_PAD + specH - norm * specH;
        if (i === firstBin) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
      ctx.restore();
    }

    // Draw clipped waterfall slice below frequency axis
    const wfRect = clippedWaterfallRect(loHz, hiHz, capLo, capHi, bins.length, SPECTRUM_LEFT_PAD, plotW);
    if (wfRect) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(SPECTRUM_LEFT_PAD, wfTop, plotW, wfH);
      ctx.clip();
      ctx.imageSmoothingEnabled = span / binHz > plotW;
      ctx.drawImage(b.wf, wfRect.sx, 0, wfRect.sw, rows, wfRect.dx, wfTop, wfRect.dw, wfH);
      ctx.restore();
    }

    // Frame border between panes
    ctx.strokeStyle = "#252c38";
    ctx.lineWidth = 1;
    ctx.strokeRect(SPECTRUM_LEFT_PAD, SPECTRUM_TOP_PAD, plotW, specH);
    ctx.strokeRect(SPECTRUM_LEFT_PAD, wfTop, plotW, wfH);

    // Live hover crosshair so users can see the exact frequency before clicking or zooming.
    if (cursor && isConnected && !isPanning) {
      const cx = frequencyToX(cursor.freqHz, viewCenterHz, span, plotW);
      if (cx !== null && cx >= SPECTRUM_LEFT_PAD && cx <= SPECTRUM_LEFT_PAD + plotW) {
        ctx.save();
        ctx.strokeStyle = "rgba(248, 250, 252, 0.45)";
        ctx.lineWidth = 1;
        ctx.setLineDash([3, 3]);
        ctx.beginPath();
        ctx.moveTo(cx, SPECTRUM_TOP_PAD);
        ctx.lineTo(cx, wfTop + wfH);
        ctx.stroke();
        ctx.setLineDash([]);
        const label = formatCursorFreqMhz(cursor.freqHz);
        ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
        const tw = ctx.measureText(label).width;
        const padX = 5;
        const boxW = tw + padX * 2;
        const boxX = Math.min(
          SPECTRUM_LEFT_PAD + plotW - boxW,
          Math.max(SPECTRUM_LEFT_PAD, cx - boxW / 2),
        );
        ctx.fillStyle = "rgba(15, 23, 42, 0.88)";
        ctx.fillRect(boxX, SPECTRUM_TOP_PAD + 4, boxW, 16);
        ctx.strokeStyle = "rgba(56, 189, 248, 0.65)";
        ctx.strokeRect(boxX, SPECTRUM_TOP_PAD + 4, boxW, 16);
        ctx.fillStyle = "#f8fafc";
        ctx.textAlign = "left";
        ctx.textBaseline = "middle";
        ctx.fillText(label, boxX + padX, SPECTRUM_TOP_PAD + 12);
        ctx.restore();
      }
    }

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
  };

  useEffect(() => {
    scheduleDraw();
  }, [displaySfft, size, vfoOffsetHz, vfoBandwidthHz, activeRange.minDb, activeRange.maxDb, activeLut, prefs.smoothing, isFrozen, cursor, isConnected, loHz, hiHz, effectiveCenterHz, isPanning, scheduleDraw]);

  const computeFreqFromEvent = (e: MouseEvent<HTMLCanvasElement>): { freqHz: number; db: number | null } | null => {
    if (!displaySfft) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const effectiveRange = validateDbRange(activeRange.minDb, activeRange.maxDb);
    const effectiveSfft = {
      centerFreqHz: (loHz + hiHz) / 2,
      sampleRateHz: hiHz - loHz,
      minDb: effectiveRange ? effectiveRange.minDb : displaySfft.minDb,
      maxDb: effectiveRange ? effectiveRange.maxDb : displaySfft.maxDb,
    };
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

  /** Drag state for smooth grab-to-pan across span and LO. */
  const dragRef = useRef<{
    x: number;
    y: number;
    startView: View;
    startCenterHz: number;
    startHzPerPx: number;
    moved: boolean;
    lastCenterHz: number | null;
  } | null>(null);

  const handlePointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0 || !isConnected || !displaySfft) return;
    const { plotW } = computeSpectrumLayout(e.currentTarget.clientWidth, e.currentTarget.clientHeight);
    dragRef.current = {
      x: e.clientX,
      y: e.clientY,
      startView: view,
      startCenterHz: effectiveCenterHz,
      startHzPerPx: (hiHz - loHz) / Math.max(1, plotW),
      moved: false,
      lastCenterHz: null,
    };
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Ignore if pointer capture is unsupported in the environment.
    }
  };

  const handlePointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (!drag || !isConnected || !displaySfft) return;
    if (!drag.moved && Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < DRAG_MIN_PX) return;
    drag.moved = true;
    activeDragRef.current = true;
    setIsPanning(true);
    const totalDeltaHz = -(e.clientX - drag.x) * drag.startHzPerPx;
    const res = panWithOverflow(
      drag.startView,
      totalDeltaHz,
      drag.startCenterHz,
      displaySfft.sampleRateHz,
      displaySfft.bins.length,
    );
    setView(res.view);
    if (onPan && (res.retuned || res.centerHz !== displaySfft.centerFreqHz)) {
      drag.lastCenterHz = res.centerHz;
      requestLoPan(res.centerHz, displaySfft.centerFreqHz, false);
    }
  };

  const finishPointer = (e: PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    activeDragRef.current = false;
    setIsPanning(false);
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // Ignore if not captured.
    }
    if (!drag) return;
    if (e.type === "pointercancel" || e.type === "lostpointercapture") {
      dragRef.current = null;
      return;
    }
    if (drag.moved && onPan && displaySfft && drag.lastCenterHz !== null) {
      requestLoPan(drag.lastCenterHz, displaySfft.centerFreqHz, true);
    }
  };

  // Smooth wheel handler: vertical wheel zooms anchored at cursor; horizontal / Shift+wheel pans smoothly.
  const wheelStateRef = useRef({ isConnected, displaySfft, onPan, requestLoPan });
  wheelStateRef.current = { isConnected, displaySfft, onPan, requestLoPan };
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      const s = wheelStateRef.current;
      if (!s.isConnected || !s.displaySfft) return;
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const { plotW } = computeSpectrumLayout(rect.width, rect.height);
      const absX = Math.abs(e.deltaX);
      const absY = Math.abs(e.deltaY);
      const isHorizontalPan = !e.ctrlKey && !e.metaKey && (e.shiftKey || absX > absY);

      if (isHorizontalPan) {
        const rawDelta = absX > absY ? e.deltaX : e.deltaY;
        const normPx = normalizeWheelDelta(rawDelta, e.deltaMode, plotW);
        if (normPx === 0) return;
        const curView = viewRef.current;
        const curSpan = s.displaySfft.sampleRateHz / curView.zoom;
        const deltaHz = (normPx / Math.max(1, plotW)) * curSpan * (e.shiftKey ? 1.25 : 1.0);
        const res = panWithOverflow(
          curView,
          deltaHz,
          effectiveCenterRef.current,
          s.displaySfft.sampleRateHz,
          s.displaySfft.bins.length,
        );
        setView(res.view);
        if (res.retuned && s.onPan) {
          s.requestLoPan(res.centerHz, s.displaySfft.centerFreqHz, false);
        }
        return;
      }

      if (e.deltaY === 0) return;
      const frac = Math.min(1, Math.max(0, (e.clientX - rect.left - SPECTRUM_LEFT_PAD) / Math.max(1, plotW)));
      const sensitivity = e.ctrlKey || e.metaKey ? 0.006 : 0.0026;
      const factor = wheelZoomFactor(e.deltaY, e.deltaMode, sensitivity);
      setView((prev) => zoomAt(prev, frac, factor, s.displaySfft!.sampleRateHz, s.displaySfft!.bins.length));
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, []);

  const handleClick = (e: MouseEvent<HTMLCanvasElement>) => {
    const dragged = dragRef.current?.moved;
    dragRef.current = null;
    if (!isConnected || dragged) return;
    const hit = computeFreqFromEvent(e);
    if (hit) onTune(hit.freqHz);
  };

  const binWidth =
    isConnected && displaySfft ? formatBinWidth(displaySfft.sampleRateHz, displaySfft.binCount) : null;
  const isZoomed = view.zoom > 1.001;

  const spectrumAriaLabel = displaySfft
    ? `${simulated ? `${tr("app.simulated")} ` : replay ? `${tr("app.recording")} ` : ""}${isFrozen ? `${tr("spectrum.frozen")}. ` : ""}${tr("spectrum.aria", {
        center: formatAxisFreqMhz(effectiveCenterHz),
        span: ((hiHz - loHz) / 1_000_000).toFixed(3),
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
        {isZoomed && (
          <button
            type="button"
            className="btn btn-xs spectrum-btn-active"
            onClick={() => setView(FULL_VIEW)}
            title={tr("full.zoomReset")}
          >
            {formatZoomLabel(view.zoom)}
          </button>
        )}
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
        <select
          className="select-mono spectrum-select"
          aria-label="Smoothing"
          value={prefs.smoothing ?? DEFAULT_SPECTRUM_SMOOTHING}
          onChange={(e) => handleSmoothingChange(e.target.value as SpectrumSmoothingPresetId)}
        >
          {SPECTRUM_SMOOTHING_PRESETS.map((preset) => (
            <option key={preset.id} value={preset.id}>
              {preset.label}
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
          className={`spectrum-canvas${displaySfft && isConnected ? " spectrum-canvas-interactive" : ""}${isPanning ? " spectrum-canvas-grabbing" : ""}`}
          role="img"
          aria-label={spectrumAriaLabel}
          onMouseMove={handleMouseMove}
          onMouseLeave={() => setCursor(null)}
          onClick={handleClick}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={finishPointer}
          onPointerCancel={finishPointer}
          onLostPointerCapture={finishPointer}
        />

        {binWidth && <span className="mono spectrum-bin-width">{binWidth}</span>}

        {(!isConnected || !displaySfft) && (
          <div className="spectrum-empty">
            {!isConnected && offlineContent ? (
              offlineContent
            ) : (
              <>
                <p className="offline-title">
                  {tr(stopped ? "spectrum.stopped" : isConnected ? "spectrum.none" : "spectrum.disconnected")}
                </p>
                {stopped && onStart && (
                  <button type="button" className="btn btn-primary spectrum-start" onClick={onStart}>
                    {tr("app.startRadio")}
                  </button>
                )}
              </>
            )}
          </div>
        )}
      </div>
    </section>
  );
}
