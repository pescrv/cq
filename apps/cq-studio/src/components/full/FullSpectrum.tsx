import { useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, PointerEvent } from "react";
import type { ConnectionState, SFFT, SigmfAnnotation, VfoSummary } from "../../bridge/types";
import { computeAutoDbRange } from "../../lib/autoRange";
import { overlaysIn, type Bandplan } from "../../lib/bandplan";
import { clampOffset } from "../../lib/fullTune";
import { tr } from "../../lib/i18n";
import {
  SPECTRUM_AXIS_HEIGHT,
  SPECTRUM_LEFT_PAD as PAD,
  SPECTRUM_TOP_PAD as TOP,
  canvasPointToFreqDb,
  computeSpectrumLayout,
  formatAxisFreqMhz,
  formatBinWidth,
  formatCursorFreqMhz,
  normalizeDb,
} from "../../lib/signal";
import {
  FULL_VIEW,
  caliper,
  clampView,
  formatDeltaHz,
  snapToBin,
  viewRange,
  zoomAt,
  type Marker,
  type View,
} from "../../lib/spectrumView";
import { clearRows, colorRow, pushRow, rowAt, rowCount } from "../../lib/waterfallHistory";
import {
  WATERFALL_COLORMAPS,
  WATERFALL_RANGE_PRESETS,
  getWaterfallLut,
  getWaterfallRangePreset,
  loadWaterfallPrefs,
  saveWaterfallPrefs,
  validateDbRange,
  type DbRange,
  type WaterfallPreferences,
} from "../../lib/waterfallPresets";
import type { FullLayout } from "./FullRadio";
import "./full.css";

export interface FullSpectrumProps {
  sfft: SFFT | null;
  connectionState: ConnectionState;
  frameCount: number;
  simulated: boolean;
  replay: boolean;
  stopped: boolean;
  vfos: readonly VfoSummary[];
  selectedVfo: string;
  mode: string;
  annotations: readonly SigmfAnnotation[];
  plan: Bandplan;
  layout: FullLayout;
  onLayout: (patch: Partial<FullLayout>) => void;
  onTune: (freqHz: number) => void;
  onVfoOffset: (vfo: string, offsetHz: number) => void;
  onVfoSelect: (vfo: string) => void;
  onAutoRange: (range: DbRange) => void;
  onFrozenChange: (frozen: boolean) => void;
}

/** Pointer travel that turns a click into a drag. */
const DRAG_PX = 4;
/** A dragged VFO lands on a multiple of this. */
const VFO_SNAP_HZ = 100;
/** How much of the persistence image is left after each new frame. */
const PHOSPHOR_FADE = "rgba(0, 0, 0, 0.18)";
const FONT = "10px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";

interface Buffers {
  wf: HTMLCanvasElement;
  row: ImageData | null;
  /** What the waterfall buffer was painted with. */
  lut: Uint8Array | null;
  minDb: number;
  maxDb: number;
  last: SFFT | null;
  peak: Float32Array | null;
  peakKey: [number, number];
  phosphor: HTMLCanvasElement | null;
  /** Geometry the persistence image was traced in. */
  phosphorKey: number[];
}

/** Paint the whole waterfall buffer from the rows kept. */
function repaint(b: Buffers, minDb: number, maxDb: number, lut: Uint8Array) {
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

/** Spectrum and waterfall with zoom, peak hold, persistence, caliper and overlays. */
export default function FullSpectrum({
  sfft,
  connectionState,
  frameCount,
  simulated,
  replay,
  stopped,
  vfos,
  selectedVfo,
  mode,
  annotations,
  plan,
  layout,
  onLayout,
  onTune,
  onVfoOffset,
  onVfoSelect,
  onAutoRange,
  onFrozenChange,
}: FullSpectrumProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const buffersRef = useRef<Buffers | null>(null);

  const [size, setSize] = useState({ width: 960, height: 340 });
  const [cursor, setCursor] = useState<{ freqHz: number; db: number | null } | null>(null);
  const [prefs, setPrefs] = useState<WaterfallPreferences>(() => loadWaterfallPrefs());
  const [autoRange, setAutoRange] = useState<DbRange | null>(null);
  const [frozen, setFrozen] = useState<SFFT | null>(null);
  const [zoomView, setView] = useState<View>(FULL_VIEW);
  const [measuring, setMeasuring] = useState(false);
  const [markers, setMarkers] = useState<Marker[]>([]);
  const [dragged, setDragged] = useState<{ vfo: string; offsetHz: number } | null>(null);

  const connected = connectionState === "connected";
  const shown = frozen ?? sfft;
  const range: DbRange = autoRange ?? getWaterfallRangePreset(prefs.rangePreset);
  const lut = getWaterfallLut(prefs.colormap);
  const { plotW, specH, wfTop, wfH } = computeSpectrumLayout(size.width, size.height);
  const view = shown ? clampView(zoomView, shown.sampleRateHz, shown.bins.length) : FULL_VIEW;
  const { loHz, hiHz } = shown ? viewRange(shown.centerFreqHz, shown.sampleRateHz, view) : { loHz: 0, hiHz: 1 };
  const xOf = (hz: number) => PAD + ((hz - loHz) / (hiHz - loHz)) * plotW;

  const updatePrefs = (patch: Partial<WaterfallPreferences>) =>
    setPrefs((prev) => {
      const next = { ...prev, ...patch };
      saveWaterfallPrefs(next);
      return next;
    });

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      // Zero while the Radio tab is hidden: keep the size, and with it the waterfall.
      if (!entry || entry.contentRect.width === 0) return;
      const width = Math.max(320, Math.floor(entry.contentRect.width));
      const height = Math.max(160, Math.floor(entry.contentRect.height));
      setSize((prev) => (prev.width === width && prev.height === height ? prev : { width, height }));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    onFrozenChange(frozen !== null);
  }, [frozen, onFrozenChange]);
  // Leaving the level with the picture frozen must not leave polling paused.
  useEffect(() => () => onFrozenChange(false), [onFrozenChange]);

  useEffect(() => {
    if (connected) return;
    buffersRef.current = null;
    clearRows();
    setFrozen(null);
    setAutoRange(null);
    setView(FULL_VIEW);
    setMarkers([]);
  }, [connected]);

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const { width, height } = size;
    const deviceW = Math.floor(width * dpr);
    const deviceH = Math.floor(height * dpr);
    if (canvas.width !== deviceW || canvas.height !== deviceH) {
      canvas.width = deviceW;
      canvas.height = deviceH;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    // The background is the CSS --scope-bg, so the pixels stay transparent.
    ctx.clearRect(0, 0, width, height);

    ctx.lineWidth = 1;
    ctx.strokeStyle = "#1c222c";
    ctx.beginPath();
    for (let i = 0; i <= 4; i += 1) {
      ctx.moveTo(PAD, TOP + (specH / 4) * i);
      ctx.lineTo(PAD + plotW, TOP + (specH / 4) * i);
    }
    ctx.stroke();

    if (!shown || !(shown.sampleRateHz > 0) || !Number.isFinite(shown.centerFreqHz) || shown.bins.length === 0) return;

    const { minDb, maxDb } = validateDbRange(range.minDb, range.maxDb) ?? { minDb: -110, maxDb: -10 };
    const bins = shown.bins;
    const binHz = shown.sampleRateHz / bins.length;
    const firstHz = shown.centerFreqHz - shown.sampleRateHz / 2;
    const span = hiHz - loHz;

    const b = (buffersRef.current ??= {
      wf: document.createElement("canvas"),
      row: null,
      lut: null,
      minDb: 0,
      maxDb: 0,
      last: null,
      peak: null,
      peakKey: [0, 0],
      phosphor: null,
      phosphorKey: [],
    });

    const fresh = !frozen && b.last !== shown;
    if (fresh) {
      // A remount gets the frame that is already on top of the history.
      if (rowAt(0)?.bins !== bins) pushRow(bins, performance.now());
      b.last = shown;
    }

    // The waterfall buffer holds one pixel per bin, so zooming only picks a slice of it.
    const rows = Math.max(1, Math.floor(wfH));
    const wfCtx = b.wf.getContext("2d");
    if (wfCtx) {
      if (b.wf.width !== bins.length || b.wf.height !== rows || b.lut !== lut || b.minDb !== minDb || b.maxDb !== maxDb) {
        b.wf.width = bins.length;
        b.wf.height = rows;
        b.row = wfCtx.createImageData(bins.length, 1);
        b.lut = lut;
        b.minDb = minDb;
        b.maxDb = maxDb;
        repaint(b, minDb, maxDb, lut);
      } else if (fresh && b.row) {
        wfCtx.drawImage(b.wf, 0, 0, bins.length, rows - 1, 0, 1, bins.length, rows - 1);
        colorRow(bins, b.row.data, bins.length, minDb, maxDb, lut);
        wfCtx.putImageData(b.row, 0, 0);
      }
    }

    // Peak hold, in bins, for as long as the capture stays where it is.
    if (!layout.peak) b.peak = null;
    else if (!b.peak || b.peak.length !== bins.length || b.peakKey[0] !== shown.centerFreqHz || b.peakKey[1] !== shown.sampleRateHz) {
      b.peak = Float32Array.from(bins);
      b.peakKey = [shown.centerFreqHz, shown.sampleRateHz];
    } else if (fresh) {
      for (let i = 0; i < bins.length; i += 1) if (bins[i] > b.peak[i] || !Number.isFinite(b.peak[i])) b.peak[i] = bins[i];
    }

    const firstBin = Math.max(0, Math.floor((loHz - firstHz) / binHz));
    const lastBin = Math.min(bins.length - 1, Math.ceil((hiHz - firstHz) / binHz));
    const trace = (target: CanvasRenderingContext2D, data: Float32Array) => {
      for (let i = firstBin; i <= lastBin; i += 1) {
        const x = PAD + ((firstHz + i * binHz - loHz) / span) * plotW;
        const y = TOP + specH - normalizeDb(data[i], minDb, maxDb) * specH;
        if (i === firstBin) target.moveTo(x, y);
        else target.lineTo(x, y);
      }
    };

    ctx.save();
    ctx.beginPath();
    ctx.rect(PAD, TOP, plotW, specH);
    ctx.clip();

    if (layout.phosphor) {
      const image = (b.phosphor ??= document.createElement("canvas"));
      const k = b.phosphorKey;
      if (k[0] !== deviceW || k[1] !== deviceH || k[2] !== loHz || k[3] !== hiHz || k[4] !== minDb || k[5] !== maxDb) {
        image.width = deviceW;
        image.height = Math.ceil((TOP + specH) * dpr);
        k[0] = deviceW;
        k[1] = deviceH;
        k[2] = loHz;
        k[3] = hiHz;
        k[4] = minDb;
        k[5] = maxDb;
      }
      const p = image.getContext("2d");
      if (p) {
        if (fresh) {
          p.setTransform(dpr, 0, 0, dpr, 0, 0);
          p.globalCompositeOperation = "destination-out";
          p.fillStyle = PHOSPHOR_FADE;
          p.fillRect(PAD, TOP, plotW, specH);
          p.globalCompositeOperation = "source-over";
          p.strokeStyle = "rgba(45, 212, 191, 0.35)";
          p.lineWidth = 1;
          p.beginPath();
          trace(p, bins);
          p.stroke();
        }
        ctx.drawImage(image, 0, 0, image.width / dpr, image.height / dpr);
      }
    } else {
      b.phosphor = null;
      b.phosphorKey.length = 0;
    }

    ctx.beginPath();
    trace(ctx, bins);
    ctx.strokeStyle = "#38bdf8";
    ctx.lineWidth = 1.4;
    ctx.stroke();
    ctx.lineTo(PAD + ((firstHz + lastBin * binHz - loHz) / span) * plotW, TOP + specH);
    ctx.lineTo(PAD + ((firstHz + firstBin * binHz - loHz) / span) * plotW, TOP + specH);
    ctx.closePath();
    ctx.fillStyle = "rgba(56, 189, 248, 0.11)";
    ctx.fill();

    if (b.peak) {
      ctx.beginPath();
      trace(ctx, b.peak);
      ctx.strokeStyle = "rgba(232, 156, 48, 0.75)";
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    ctx.restore();

    // Bin `i` is the pixel `[i, i + 1)` of the buffer, centred on its frequency.
    ctx.imageSmoothingEnabled = span / binHz > plotW;
    ctx.drawImage(b.wf, (loHz - firstHz) / binHz + 0.5, 0, span / binHz, rows, PAD, wfTop, plotW, wfH);

    ctx.font = FONT;
    ctx.textBaseline = "middle";
    ctx.textAlign = "right";
    ctx.fillStyle = "#8d97a6";
    for (let i = 0; i <= 4; i += 1) ctx.fillText(`${(maxDb - ((maxDb - minDb) / 4) * i).toFixed(0)}`, PAD - 6, TOP + (specH / 4) * i);

    const ticks = plotW < 480 ? 2 : plotW < 700 ? 4 : 6;
    for (let i = 0; i <= ticks; i += 1) {
      const x = PAD + (i / ticks) * plotW;
      ctx.strokeStyle = "#171c25";
      ctx.beginPath();
      ctx.moveTo(x, TOP);
      ctx.lineTo(x, TOP + specH);
      ctx.stroke();
      ctx.textAlign = i === 0 ? "left" : i === ticks ? "right" : "center";
      ctx.fillStyle = i === ticks / 2 ? "#f0f2f5" : "#8d97a6";
      ctx.fillText(formatAxisFreqMhz(loHz + (i / ticks) * span), x, TOP + specH + SPECTRUM_AXIS_HEIGHT / 2);
    }

    ctx.strokeStyle = "#252c38";
    ctx.strokeRect(PAD, TOP, plotW, specH);
    ctx.strokeRect(PAD, wfTop, plotW, wfH);

    // Caliper lines: the frequency across both panes, the time across the waterfall.
    ctx.font = FONT;
    ctx.fillStyle = "#fbbf24";
    ctx.strokeStyle = "#fbbf24";
    ctx.textAlign = "left";
    markers.forEach((m, i) => {
      const x = PAD + ((m.hz - loHz) / span) * plotW;
      if (x >= PAD && x <= PAD + plotW) {
        ctx.beginPath();
        ctx.moveTo(x, TOP);
        ctx.lineTo(x, TOP + specH);
        ctx.moveTo(x, wfTop);
        ctx.lineTo(x, wfTop + wfH);
        ctx.stroke();
        ctx.fillText(i === 0 ? "A" : "B", x + 3, wfTop + wfH - 8);
      }
      if (m.timeMs === null) return;
      for (let y = 0; y < Math.min(rows, rowCount()); y += 1) {
        if (rowAt(y)?.timeMs !== m.timeMs) continue;
        ctx.beginPath();
        ctx.moveTo(PAD, wfTop + y + 0.5);
        ctx.lineTo(PAD + plotW, wfTop + y + 0.5);
        ctx.stroke();
        break;
      }
    });

    ctx.save();
    ctx.fillStyle = "#8d97a6";
    ctx.font = "9px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.textAlign = "right";
    ctx.textBaseline = "top";
    ctx.fillText("WF", PAD - 6, wfTop + 2);
    ctx.translate(9, TOP + specH / 2);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText("dBFS", 0, 0);
    ctx.restore();
  }, [shown, frozen, size, range.minDb, range.maxDb, lut, loHz, hiHz, layout.peak, layout.phosphor, markers]);

  // Wheel tunes/pans the receiver even at 1x zoom; Ctrl/Meta+wheel (or trackpad pinch) zooms about the pointer.
  const wheelAccumRef = useRef({ x: 0, y: 0, lastAt: 0 });
  const pendingTuneRef = useRef<{ hz: number; at: number } | null>(null);
  const wheelRef = useRef<(e: WheelEvent) => void>(() => undefined);
  wheelRef.current = (e) => {
    if (!shown) return;
    e.preventDefault();
    if (e.ctrlKey || e.metaKey) {
      const x = e.clientX - (stageRef.current?.getBoundingClientRect().left ?? 0);
      const frac = Math.min(1, Math.max(0, (x - PAD) / plotW));
      setView(zoomAt(view, frac, Math.exp(-e.deltaY * 0.005), shown.sampleRateHz, shown.bins.length));
      return;
    }
    const now = performance.now();
    const acc = wheelAccumRef.current;
    if (now - acc.lastAt > 250) {
      acc.x = 0;
      acc.y = 0;
    }
    acc.lastAt = now;
    const absX = Math.abs(e.deltaX);
    const absY = Math.abs(e.deltaY);
    const sideways = e.shiftKey || absX > absY;
    if (sideways && view.zoom > 1.001) {
      const travel = e.deltaX || e.deltaY;
      const next = clampView(
        { ...view, panHz: view.panHz + (travel / plotW) * (hiHz - loHz) },
        shown.sampleRateHz,
        shown.bins.length,
      );
      if (Math.abs(next.panHz - view.panHz) > 1) {
        setView(next);
        return;
      }
    }
    const delta = absX > absY ? e.deltaX : e.deltaY;
    if (delta === 0) return;
    acc.y += delta;
    if (Math.abs(acc.y) < 16) return;
    const dir = absX > absY ? Math.sign(acc.y) : acc.y < 0 ? 1 : -1;
    acc.y = 0;
    const fast = e.shiftKey ? 5 : 1;
    const activeVfo = vfos.find((v) => v.name === selectedVfo);
    const serverHz = shown.centerFreqHz + (activeVfo?.offset ?? 0);
    const baseHz =
      pendingTuneRef.current && now - pendingTuneRef.current.at < 300
        ? pendingTuneRef.current.hz
        : serverHz;
    const baseStep = Math.max(1_000, Math.round(shown.sampleRateHz / 200));
    const nextHz = Math.round(baseHz + dir * baseStep * fast);
    pendingTuneRef.current = { hz: nextHz, at: now };
    onTune(nextHz);
  };
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => wheelRef.current(e);
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  const pointers = useRef(new Map<number, number>());
  const press = useRef<{ x: number; y: number; vfo: VfoSummary | null; panHz: number; moved: boolean } | null>(null);
  const pinch = useRef<{ gap: number; view: View; frac: number } | null>(null);

  const local = (e: PointerEvent) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return { x: e.clientX - rect.left, y: e.clientY - rect.top };
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !shown || !connected) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const { x, y } = local(e);
    pointers.current.set(e.pointerId, x);
    if (pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()];
      pinch.current = { gap: Math.max(1, Math.abs(a - b)), view, frac: Math.min(1, Math.max(0, ((a + b) / 2 - PAD) / plotW)) };
      press.current = null;
      return;
    }
    const name = (e.target as HTMLElement).closest<HTMLElement>("[data-vfo]")?.dataset.vfo;
    press.current = { x, y, vfo: vfos.find((v) => v.name === name) ?? null, panHz: view.panHz, moved: false };
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!shown) return;
    const { x, y } = local(e);
    setCursor(
      canvasPointToFreqDb(x, y, size.width, size.height, {
        centerFreqHz: shown.centerFreqHz + view.panHz,
        sampleRateHz: hiHz - loHz,
        minDb: range.minDb,
        maxDb: range.maxDb,
      }),
    );
    if (pointers.current.has(e.pointerId)) pointers.current.set(e.pointerId, x);
    if (pinch.current && pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()];
      const { gap, view: from, frac } = pinch.current;
      setView(zoomAt(from, frac, Math.abs(a - b) / gap, shown.sampleRateHz, shown.bins.length));
      return;
    }
    const p = press.current;
    if (!p) return;
    if (!p.moved && Math.hypot(x - p.x, y - p.y) <= DRAG_PX) return;
    p.moved = true;
    const hzPerPx = (hiHz - loHz) / plotW;
    if (p.vfo) {
      const raw = Math.round((p.vfo.offset + (x - p.x) * hzPerPx) / VFO_SNAP_HZ) * VFO_SNAP_HZ;
      const offsetHz = Math.round(clampOffset(raw, p.vfo.bandwidth, shown.sampleRateHz));
      if (dragged?.vfo === p.vfo.name && dragged.offsetHz === offsetHz) return;
      setDragged({ vfo: p.vfo.name, offsetHz });
      onVfoOffset(p.vfo.name, offsetHz);
    } else {
      setView(clampView({ ...view, panHz: p.panHz - (x - p.x) * hzPerPx }, shown.sampleRateHz, shown.bins.length));
    }
  };

  const onPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    pointers.current.delete(e.pointerId);
    if (pointers.current.size < 2) pinch.current = null;
    const p = press.current;
    press.current = null;
    if (!p || p.moved || !shown || e.type === "pointercancel") return;
    const { x, y } = local(e);
    if (x < PAD || x > PAD + plotW) return;
    const hz = loHz + ((x - PAD) / plotW) * (hiHz - loHz);
    if (measuring) {
      const row = Math.floor(y - wfTop);
      const marker: Marker = {
        hz: snapToBin(hz, shown.centerFreqHz, shown.sampleRateHz, shown.bins.length),
        timeMs: row >= 0 ? (rowAt(row)?.timeMs ?? null) : null,
      };
      setMarkers((prev) => (prev.length === 1 ? [prev[0], marker] : [marker]));
    } else if (p.vfo && p.vfo.name !== selectedVfo) {
      onVfoSelect(p.vfo.name);
    } else {
      onTune(Math.round(hz));
    }
  };

  // The server's word replaces the dragged position once the pointer is up.
  useEffect(() => {
    if (!press.current) setDragged(null);
  }, [vfos]);

  /** A stretch of spectrum as a positioned box, or `null` when it is off screen. */
  const box = (lo: number, hi: number, top: number, height: number): CSSProperties | null => {
    const left = Math.max(PAD, xOf(lo));
    const right = Math.min(PAD + plotW, xOf(hi));
    return right > left ? { left, width: right - left, top, height } : null;
  };

  const zoomBy = (factor: number) =>
    shown && setView(zoomAt(view, 0.5, factor, shown.sampleRateHz, shown.bins.length));

  const overlays = useMemo(() => overlaysIn(plan, loHz, hiHz), [plan, loHz, hiHz]);
  const measured = markers.length === 2 ? caliper(markers[0], markers[1]) : null;

  const toggle = (label: string, pressed: boolean, onClick: () => void, disabled = false) => (
    <button
      type="button"
      className={`btn btn-xs${pressed ? " spectrum-btn-active" : ""}`}
      aria-pressed={pressed}
      disabled={disabled}
      onClick={onClick}
    >
      {label}
    </button>
  );

  const ariaLabel = shown
    ? `${simulated ? `${tr("app.simulated")} ` : replay ? `${tr("app.recording")} ` : ""}${frozen ? `${tr("spectrum.frozen")}. ` : ""}${tr(
        "spectrum.aria",
        {
          center: formatAxisFreqMhz(shown.centerFreqHz),
          span: (shown.sampleRateHz / 1_000_000).toFixed(3),
          frames: frameCount,
        },
      )}`
    : tr(connected ? "spectrum.none" : "spectrum.disconnected");

  return (
    <section className="panel panel-spectrum full-spectrum">
      <div className="spectrum-toolbar">
        {shown && (
          <span className="mono full-span">
            {tr("full.span")} <strong>{((hiHz - loHz) / 1_000_000).toFixed(3)} MHz</strong>
            {` · ${formatBinWidth(shown.sampleRateHz, shown.bins.length)}`}
          </span>
        )}
        <span className="mono full-readout" role="status">
          {measuring && markers.length > 0
            ? measured
              ? `Δf ${formatDeltaHz(measured.df)}${measured.dt === null ? "" : ` · Δt ${measured.dt.toFixed(3)} s`}`
              : `A ${formatCursorFreqMhz(markers[0].hz)}`
            : cursor
              ? `${formatCursorFreqMhz(cursor.freqHz)}${cursor.db === null ? "" : ` · ${cursor.db.toFixed(1)} dBFS`}`
              : ""}
        </span>
        <button type="button" className="btn btn-xs" disabled={!shown || view.zoom <= 1} onClick={() => zoomBy(0.5)} aria-label={tr("full.zoomOut")}>
          −
        </button>
        <button type="button" className="btn btn-xs full-zoom" disabled={!shown || view.zoom <= 1} onClick={() => setView(FULL_VIEW)} title={tr("full.zoomReset")}>
          ×{view.zoom.toFixed(view.zoom < 10 ? 1 : 0)}
        </button>
        <button type="button" className="btn btn-xs" disabled={!shown} onClick={() => zoomBy(2)} aria-label={tr("full.zoomIn")}>
          +
        </button>
        <select
          className="select-mono spectrum-select"
          aria-label={tr("spectrum.colormap")}
          value={prefs.colormap}
          onChange={(e) => updatePrefs({ colormap: e.target.value as WaterfallPreferences["colormap"] })}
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
          onChange={(e) => {
            setAutoRange(null);
            updatePrefs({ rangePreset: e.target.value as WaterfallPreferences["rangePreset"] });
          }}
        >
          {autoRange && <option value="auto">{tr("spectrum.auto")}</option>}
          {WATERFALL_RANGE_PRESETS.map((preset) => (
            <option key={preset.id} value={preset.id}>
              {tr(`range.${preset.id}`)}
            </option>
          ))}
        </select>
        {toggle(tr("full.peak"), layout.peak, () => onLayout({ peak: !layout.peak }))}
        {toggle(tr("full.phosphor"), layout.phosphor, () => onLayout({ phosphor: !layout.phosphor }))}
        {toggle(tr("full.caliper"), measuring, () => {
          setMeasuring(!measuring);
          setMarkers([]);
        })}
        <button
          type="button"
          className="btn btn-xs"
          disabled={!connected || !sfft}
          onClick={() => {
            const next = sfft ? computeAutoDbRange(sfft.bins) : null;
            if (!next) return;
            setAutoRange(next);
            onAutoRange(next);
          }}
        >
          {tr("spectrum.autoDb")}
        </button>
        {toggle(tr(frozen ? "spectrum.resume" : "spectrum.freeze"), frozen !== null, () => setFrozen(frozen ? null : sfft), !connected || !shown)}
      </div>

      <div
        ref={stageRef}
        className={`full-stage${shown && connected ? " full-stage-live" : ""}`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onPointerLeave={() => setCursor(null)}
      >
        <canvas ref={canvasRef} className="spectrum-canvas" role="img" aria-label={ariaLabel} />

        {shown && connected && (
          <>
            {overlays.map((o) => {
              const style = box(o.loHz, o.hiHz, TOP + specH - 15, 14);
              // A sliver has no room for a readable label.
              return (
                style &&
                Number(style.width) >= 40 && (
                  <div key={`${o.loHz}-${o.label}`} className="full-segment mono" style={style}>
                    {o.label}
                  </div>
                )
              );
            })}
            {annotations.map((a, i) => {
              const style = box(a.freqLowerHz, a.freqUpperHz, TOP, wfTop + wfH - TOP);
              return (
                style && (
                  <div key={`${i}-${a.label}`} className="full-annotation mono" style={style}>
                    <span style={{ top: specH - 31 }}>{a.label}</span>
                  </div>
                )
              );
            })}
            {vfos.map((v, i) => {
              const hz = shown.centerFreqHz + (dragged?.vfo === v.name ? dragged.offsetHz : v.offset);
              const x = xOf(hz);
              const half = Math.max(((v.bandwidth / (hiHz - loHz)) * plotW) / 2, 3);
              if (x + half < PAD || x - half > PAD + plotW) return null;
              const selected = v.name === selectedVfo;
              const left = Math.max(PAD, x - half);
              return (
                <div
                  key={v.name}
                  className={`full-vfo${selected ? " full-vfo-selected" : ""}`}
                  data-vfo={v.name}
                  data-hz={hz}
                  style={{ left, width: Math.min(PAD + plotW, x + half) - left, top: TOP, height: specH }}
                >
                  {x >= PAD && x <= PAD + plotW && <span className="full-vfo-line" style={{ left: x - left }} />}
                  <button
                    type="button"
                    className="full-vfo-tag mono"
                    // Each keeps its own line, so tags of close VFOs stay readable.
                    style={{ left: Math.min(Math.max(x - left, PAD + 48 - left), PAD + plotW - 48 - left), top: 2 + (i % 4) * 17 }}
                    aria-pressed={selected}
                    // The pointer is handled by the stage; this is for the keyboard.
                    onClick={(e) => e.detail === 0 && onVfoSelect(v.name)}
                  >
                    {v.name}
                    {selected ? ` · ${mode}` : ""}
                  </button>
                </div>
              );
            })}
          </>
        )}

        {(!connected || !shown) && (
          <div className="spectrum-empty">
            <p className="offline-title">{tr(stopped ? "spectrum.stopped" : connected ? "spectrum.none" : "spectrum.disconnected")}</p>
          </div>
        )}
      </div>
    </section>
  );
}
