import { useEffect, useMemo, useRef, useState } from "react";
import type { PointerEvent } from "react";
import type { SFFT, VfoSummary } from "../../bridge/types";
import { overlaysIn, type Bandplan } from "../../lib/bandplan";
import { tr } from "../../lib/i18n";
import {
  SPECTRUM_LEFT_PAD as PAD,
  SPECTRUM_RIGHT_PAD as RIGHT_PAD,
  formatAxisFreqMhz,
  normalizeDb,
} from "../../lib/signal";
import {
  MINIMAP_CONTEXT_MULT,
  hzToMinimapFraction,
  minimapFractionToHz,
  minimapHitTest,
  minimapResizeLens,
  minimapRange,
  reconcileMinimapAnchor,
  type MinimapHitZone,
  type View,
} from "../../lib/spectrumView";

export const MINIMAP_HEIGHT = 42;
import type { SpectrumStore } from "../../lib/spectrumStore";

const PANO_BINS = 512;
const DRAG_PX = 4;
const MIN_LENS_VISUAL_PX = 14;
const TICK_FONT = "9px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";

export interface SpectrumMinimapProps {
  sfft: SFFT | null;
  store?: SpectrumStore;
  connected: boolean;
  viewLoHz: number;
  viewHiHz: number;
  effectiveCenterHz: number;
  view: View;
  minDb: number;
  maxDb: number;
  peakHold: Float32Array | null;
  vfos: readonly VfoSummary[];
  selectedVfo: string;
  draggedVfo: { vfo: string; offsetHz: number } | null;
  plan: Bandplan;
  width: number;
  onJump: (targetHz: number) => void;
  onScrub: (targetCenterHz: number, phase: "move" | "end") => void;
  onResizeLens: (nextView: View) => void;
  onReset: () => void;
  onWheelEvent?: (e: WheelEvent, frac: number) => void;
}

interface PanoCache {
  loHz: number;
  hiHz: number;
  bins: Float32Array;
  valid: Uint8Array;
}

interface DragState {
  mode: "lens" | "track" | "left-edge" | "right-edge";
  startX: number;
  moved: boolean;
  grabOffsetHz: number;
  anchorLoHz: number;
  anchorHiHz: number;
  startViewLoHz: number;
  startViewHiHz: number;
  lastTargetCenterHz: number | null;
}

/** Interactive bottom panoramic overview minimap with draggable & resizable viewport lens. */
export default function SpectrumMinimap({
  sfft,
  store,
  connected,
  viewLoHz,
  viewHiHz,
  effectiveCenterHz,
  view,
  minDb,
  maxDb,
  peakHold,
  vfos,
  selectedVfo,
  draggedVfo,
  plan,
  width,
  onJump,
  onScrub,
  onResizeLens,
  onReset,
  onWheelEvent,
}: SpectrumMinimapProps) {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const panoRef = useRef<PanoCache | null>(null);
  const dragRef = useRef<DragState | null>(null);

  const [anchorCenterHz, setAnchorCenterHz] = useState<number | null>(null);
  const [hoverZone, setHoverZone] = useState<MinimapHitZone | null>(null);
  const [draggingMode, setDraggingMode] = useState<DragState["mode"] | null>(null);

  const plotW = Math.max(64, width - PAD - RIGHT_PAD);
  const active = Boolean(connected && (sfft || store?.getLatestSfft()) && ((sfft ?? store?.getLatestSfft())?.sampleRateHz ?? 0) > 0 && ((sfft ?? store?.getLatestSfft())?.bins.length ?? 0) > 0);
  const sampleRateHz = (sfft ?? store?.getLatestSfft())?.sampleRateHz ?? 1;

  // Reset panoramic cache & anchor when disconnected.
  useEffect(() => {
    if (!connected) {
      panoRef.current = null;
      setAnchorCenterHz(null);
    }
  }, [connected]);

  // Keep anchor stable while scrubbing; reconcile smoothly when capture drifts near edges or jumps bands.
  useEffect(() => {
    if (!active || dragRef.current) return;
    setAnchorCenterHz((prev) => reconcileMinimapAnchor(prev, effectiveCenterHz, sampleRateHz, MINIMAP_CONTEXT_MULT));
  }, [active, effectiveCenterHz, sampleRateHz]);

  const mapCenter = anchorCenterHz ?? effectiveCenterHz;
  const map = useMemo(
    () => minimapRange(mapCenter, sampleRateHz, MINIMAP_CONTEXT_MULT),
    [mapCenter, sampleRateHz],
  );
  const overlays = useMemo(() => (active ? overlaysIn(plan, map.loHz, map.hiHz) : []), [active, plan, map.loHz, map.hiHz]);

  // Compute raw & visually-clamped lens pixel coordinates.
  const lensMetrics = useMemo(() => {
    if (!active) return { left: PAD, right: PAD + plotW, rawLeft: PAD, rawRight: PAD + plotW };
    const rawLeft = PAD + hzToMinimapFraction(viewLoHz, map.loHz, map.hiHz) * plotW;
    const rawRight = PAD + hzToMinimapFraction(viewHiHz, map.loHz, map.hiHz) * plotW;
    const rawW = Math.max(0, rawRight - rawLeft);
    const visW = Math.max(MIN_LENS_VISUAL_PX, rawW);
    const center = (rawLeft + rawRight) / 2;
    const left = Math.max(PAD, Math.min(PAD + plotW - visW, center - visW / 2));
    const right = Math.min(PAD + plotW, left + visW);
    return { left, right, rawLeft, rawRight };
  }, [active, viewLoHz, viewHiHz, map.loHz, map.hiHz, plotW]);

  // Stamp live SFFT frames into the panoramic cache (envelope max per bin; zero synthetic pixels).
  useEffect(() => {
    if (!active || !sfft) return;
    let pano = panoRef.current;
    if (!pano || Math.abs(pano.loHz - map.loHz) > 1 || Math.abs(pano.hiHz - map.hiHz) > 1) {
      const nextBins = new Float32Array(PANO_BINS);
      const nextValid = new Uint8Array(PANO_BINS);
      // Re-project overlapping visited bins so panning past the minimap edge keeps recent trail.
      if (pano && pano.hiHz > map.loHz && pano.loHz < map.hiHz) {
        const oldSpan = pano.hiHz - pano.loHz;
        const newSpan = map.hiHz - map.loHz;
        for (let i = 0; i < PANO_BINS; i += 1) {
          if (!pano.valid[i]) continue;
          const hz = pano.loHz + ((i + 0.5) / PANO_BINS) * oldSpan;
          const j = Math.floor(((hz - map.loHz) / newSpan) * PANO_BINS);
          if (j >= 0 && j < PANO_BINS) {
            if (!nextValid[j] || pano.bins[i] > nextBins[j]) nextBins[j] = pano.bins[i];
            nextValid[j] = 1;
          }
        }
      }
      pano = { loHz: map.loHz, hiHz: map.hiHz, bins: nextBins, valid: nextValid };
      panoRef.current = pano;
    }

    const bins = sfft.bins;
    const capLo = sfft.centerFreqHz - sfft.sampleRateHz / 2;
    const capHi = sfft.centerFreqHz + sfft.sampleRateHz / 2;
    const span = map.hiHz - map.loHz;
    if (capHi <= map.loHz || capLo >= map.hiHz || span <= 0) return;

    const binHz = sfft.sampleRateHz / bins.length;
    const startPano = Math.max(0, Math.floor(((capLo - map.loHz) / span) * PANO_BINS));
    const endPano = Math.min(PANO_BINS - 1, Math.ceil(((capHi - map.loHz) / span) * PANO_BINS));
    for (let j = startPano; j <= endPano; j += 1) {
      const cellLo = map.loHz + (j / PANO_BINS) * span;
      const cellHi = map.loHz + ((j + 1) / PANO_BINS) * span;
      const b0 = Math.max(0, Math.floor((cellLo - capLo) / binHz));
      const b1 = Math.min(bins.length - 1, Math.ceil((cellHi - capLo) / binHz));
      if (b0 > b1) continue;
      let peak = -Infinity;
      for (let b = b0; b <= b1; b += 1) {
        const v = bins[b];
        if (Number.isFinite(v) && v > peak) peak = v;
      }
      if (Number.isFinite(peak)) {
        pano.bins[j] = peak;
        pano.valid[j] = 1;
      }
    }
  }, [active, sfft, map.loHz, map.hiHz]);

  // Paint the minimap canvas.
  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const h = MINIMAP_HEIGHT;
    const deviceW = Math.floor(width * dpr);
    const deviceH = Math.floor(h * dpr);
    if (canvas.width !== deviceW || canvas.height !== deviceH) {
      canvas.width = deviceW;
      canvas.height = deviceH;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, h);

    const rulerH = 11;
    const plotTop = rulerH;
    const plotH = h - rulerH - 2;
    const plotBottom = plotTop + plotH;

    // Left gutter label aligned with WF / dBFS above.
    ctx.font = TICK_FONT;
    ctx.fillStyle = "#6e7888";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    ctx.fillText("MAP", PAD - 6, plotTop + plotH / 2);

    // Top micro frequency ruler strip (keeps ticks 100% clear of peaks and VFO cap).
    ctx.fillStyle = "#0a0d11";
    ctx.fillRect(PAD, 0, plotW, rulerH);

    // Recessed scope well for the spectrum trace & lens.
    ctx.fillStyle = "#07090c";
    ctx.fillRect(PAD, plotTop, plotW, plotH);

    if (!active || !sfft) {
      ctx.strokeStyle = "#1f2632";
      ctx.lineWidth = 1;
      ctx.strokeRect(PAD + 0.5, plotTop + 0.5, plotW - 1, plotH - 1);
      return;
    }

    const xOf = (hz: number) => PAD + hzToMinimapFraction(hz, map.loHz, map.hiHz) * plotW;

    // Start, center, end frequency ticks in tabular mono along the dedicated micro ruler.
    ctx.font = TICK_FONT;
    ctx.textBaseline = "middle";
    ctx.fillStyle = "#8d97a6";
    ctx.textAlign = "left";
    ctx.fillText(formatAxisFreqMhz(map.loHz), PAD + 2, rulerH / 2 + 0.5);
    if (plotW >= 260) {
      ctx.fillStyle = "#c3cad6";
      ctx.textAlign = "center";
      ctx.fillText(formatAxisFreqMhz(map.centerHz), PAD + plotW / 2, rulerH / 2 + 0.5);
    }
    ctx.fillStyle = "#8d97a6";
    ctx.textAlign = "right";
    ctx.fillText(formatAxisFreqMhz(map.hiHz), PAD + plotW - 2, rulerH / 2 + 0.5);

    ctx.save();
    ctx.beginPath();
    ctx.rect(PAD, plotTop, plotW, plotH);
    ctx.clip();

    // Subtle quarter-grid lines.
    ctx.strokeStyle = "#141922";
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let i = 1; i < 4; i += 1) {
      const gx = PAD + (i / 4) * plotW;
      ctx.moveTo(gx, plotTop);
      ctx.lineTo(gx, plotBottom);
    }
    ctx.stroke();

    // Subtle bandplan region strip along bottom 9 px.
    const bandH = 9;
    const bandTop = plotBottom - bandH;
    ctx.font = "8px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.textBaseline = "middle";
    ctx.textAlign = "left";
    for (const o of overlays) {
      const left = Math.max(PAD, xOf(o.loHz));
      const right = Math.min(PAD + plotW, xOf(o.hiHz));
      const w = right - left;
      if (w < 2) continue;
      ctx.fillStyle = "rgba(54, 64, 80, 0.22)";
      ctx.fillRect(left, bandTop, w, bandH);
      ctx.strokeStyle = "rgba(110, 120, 136, 0.4)";
      ctx.beginPath();
      ctx.moveTo(left + 0.5, bandTop);
      ctx.lineTo(left + 0.5, plotBottom);
      ctx.stroke();
      if (w >= 64) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(left + 2, bandTop, w - 4, bandH);
        ctx.clip();
        ctx.fillStyle = "#768194";
        ctx.fillText(o.label, left + 3, bandTop + bandH / 2 + 0.5);
        ctx.restore();
      }
    }

    const traceTop = plotTop + 2;
    const traceH = Math.max(10, plotBottom - traceTop - 2);
    const traceBottom = traceTop + traceH;

    // 1. Panoramic visited trace (dimmed historical context).
    const pano = panoRef.current;
    if (pano) {
      ctx.strokeStyle = "rgba(56, 189, 248, 0.32)";
      ctx.fillStyle = "rgba(56, 189, 248, 0.05)";
      ctx.lineWidth = 1;
      let runStart = -1;
      const flushRun = (endIdx: number) => {
        if (runStart < 0 || endIdx < runStart) return;
        ctx.beginPath();
        for (let i = runStart; i <= endIdx; i += 1) {
          const x = PAD + ((i + 0.5) / PANO_BINS) * plotW;
          const y = traceBottom - normalizeDb(pano.bins[i], minDb, maxDb) * traceH;
          if (i === runStart) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.stroke();
        const xEnd = PAD + ((endIdx + 0.5) / PANO_BINS) * plotW;
        const xStart = PAD + ((runStart + 0.5) / PANO_BINS) * plotW;
        ctx.lineTo(xEnd, traceBottom);
        ctx.lineTo(xStart, traceBottom);
        ctx.closePath();
        ctx.fill();
        runStart = -1;
      };
      for (let i = 0; i < PANO_BINS; i += 1) {
        if (pano.valid[i]) {
          if (runStart < 0) runStart = i;
        } else {
          flushRun(i - 1);
        }
      }
      flushRun(PANO_BINS - 1);
    }

    // 2. Live captured span highlight + crisp live spectrum trace (max-bucketed).
    const capLo = sfft.centerFreqHz - sfft.sampleRateHz / 2;
    const capHi = sfft.centerFreqHz + sfft.sampleRateHz / 2;
    const capLeft = Math.max(PAD, xOf(capLo));
    const capRight = Math.min(PAD + plotW, xOf(capHi));
    if (capRight > capLeft) {
      ctx.fillStyle = "rgba(56, 189, 248, 0.055)";
      ctx.fillRect(capLeft, plotTop, capRight - capLeft, plotH);

      const bins = sfft.bins;
      const samples = Math.max(24, Math.min(bins.length, Math.ceil(capRight - capLeft)));
      const binHz = sfft.sampleRateHz / bins.length;
      const drawSampled = (data: Float32Array, stroke: string, fillGrad: CanvasGradient | null, lineW: number) => {
        ctx.beginPath();
        let firstX = capLeft;
        let lastX = capLeft;
        let started = false;
        for (let s = 0; s < samples; s += 1) {
          const px = capLeft + (s / Math.max(1, samples - 1)) * (capRight - capLeft);
          const f0 = map.loHz + ((px - PAD) / plotW) * map.spanHz;
          const f1 = map.loHz + ((px + (capRight - capLeft) / samples - PAD) / plotW) * map.spanHz;
          const b0 = Math.max(0, Math.floor((f0 - capLo) / binHz));
          const b1 = Math.min(data.length - 1, Math.max(b0, Math.ceil((f1 - capLo) / binHz)));
          let peak = -Infinity;
          for (let b = b0; b <= b1; b += 1) {
            if (data[b] > peak) peak = data[b];
          }
          if (!Number.isFinite(peak)) continue;
          const y = traceBottom - normalizeDb(peak, minDb, maxDb) * traceH;
          if (!started) {
            ctx.moveTo(px, y);
            firstX = px;
            started = true;
          } else {
            ctx.lineTo(px, y);
          }
          lastX = px;
        }
        if (!started) return;
        ctx.strokeStyle = stroke;
        ctx.lineWidth = lineW;
        ctx.stroke();
        if (fillGrad) {
          ctx.lineTo(lastX, traceBottom);
          ctx.lineTo(firstX, traceBottom);
          ctx.closePath();
          ctx.fillStyle = fillGrad;
          ctx.fill();
        }
      };

      const grad = ctx.createLinearGradient(0, traceTop, 0, traceBottom);
      grad.addColorStop(0, "rgba(56, 189, 248, 0.24)");
      grad.addColorStop(1, "rgba(56, 189, 248, 0.02)");
      drawSampled(bins, "#38bdf8", grad, 1.15);

      if (peakHold && peakHold.length === bins.length) {
        drawSampled(peakHold, "rgba(232, 156, 48, 0.68)", null, 0.9);
      }

      // Subtle live capture boundary ticks.
      ctx.strokeStyle = "rgba(56, 189, 248, 0.32)";
      ctx.lineWidth = 1;
      ctx.setLineDash([2, 2]);
      ctx.beginPath();
      const rawCapL = xOf(capLo);
      const rawCapR = xOf(capHi);
      if (rawCapL >= PAD && rawCapL <= PAD + plotW) {
        ctx.moveTo(rawCapL + 0.5, plotTop);
        ctx.lineTo(rawCapL + 0.5, plotBottom);
      }
      if (rawCapR >= PAD && rawCapR <= PAD + plotW) {
        ctx.moveTo(rawCapR - 0.5, plotTop);
        ctx.lineTo(rawCapR - 0.5, plotBottom);
      }
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // 3. Dimmed vignette outside active viewport lens.
    const { left: lensL, right: lensR } = lensMetrics;
    ctx.fillStyle = "rgba(6, 8, 11, 0.48)";
    if (lensL > PAD) ctx.fillRect(PAD, plotTop, lensL - PAD, plotH);
    if (lensR < PAD + plotW) ctx.fillRect(lensR, plotTop, PAD + plotW - lensR, plotH);

    // 4. Viewport window lens with crisp cyan rails & amber edge handles.
    const lensW = Math.max(1, lensR - lensL);
    const lensHot = hoverZone === "lens" || draggingMode === "lens" || draggingMode === "track";
    ctx.fillStyle = lensHot ? "rgba(56, 189, 248, 0.18)" : "rgba(56, 189, 248, 0.12)";
    ctx.fillRect(lensL, plotTop, lensW, plotH);

    ctx.strokeStyle = lensHot ? "#7dd3fc" : "#38bdf8";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(lensL, plotTop + 0.5);
    ctx.lineTo(lensR, plotTop + 0.5);
    ctx.moveTo(lensL, plotBottom - 0.5);
    ctx.lineTo(lensR, plotBottom - 0.5);
    ctx.stroke();

    // Crisp left & right edge handles (amber, brightening on hover/resize).
    const leftHot = hoverZone === "left-edge" || draggingMode === "left-edge";
    const rightHot = hoverZone === "right-edge" || draggingMode === "right-edge";
    const handleW = 2.5;
    ctx.fillStyle = leftHot ? "#f5b85c" : "#e89c30";
    ctx.fillRect(lensL, plotTop, handleW, plotH);
    ctx.fillStyle = rightHot ? "#f5b85c" : "#e89c30";
    ctx.fillRect(lensR - handleW, plotTop, handleW, plotH);

    // Micro grip pips centered inside edge handles when lens is wide enough.
    if (lensW >= 22) {
      ctx.fillStyle = "#0d1014";
      ctx.fillRect(lensL + 0.75, plotTop + plotH / 2 - 4, 1, 8);
      ctx.fillRect(lensR - handleW + 0.75, plotTop + plotH / 2 - 4, 1, 8);
    }

    // 5. VFO marker ticks (secondary in teal, selected in CQ amber needle).
    for (const v of vfos) {
      const offset = draggedVfo?.vfo === v.name ? draggedVfo.offsetHz : v.offset;
      const vfoHz = effectiveCenterHz + offset;
      const vx = xOf(vfoHz);
      if (vx < PAD || vx > PAD + plotW) continue;
      const isSelected = v.name === selectedVfo;
      if (isSelected) {
        ctx.strokeStyle = "#e89c30";
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.moveTo(vx, plotTop);
        ctx.lineTo(vx, plotBottom);
        ctx.stroke();
        // Top amber needle cap triangle.
        ctx.fillStyle = "#f5b85c";
        ctx.beginPath();
        ctx.moveTo(vx, plotTop + 5);
        ctx.lineTo(vx - 3.5, plotTop);
        ctx.lineTo(vx + 3.5, plotTop);
        ctx.closePath();
        ctx.fill();
      } else {
        ctx.strokeStyle = "rgba(45, 212, 191, 0.75)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(vx, plotTop + 2);
        ctx.lineTo(vx, plotBottom - 2);
        ctx.stroke();
      }
    }

    ctx.restore();

    // Outer crisp frame border around the spectrum track.
    ctx.strokeStyle = "#252c38";
    ctx.lineWidth = 1;
    ctx.strokeRect(PAD + 0.5, plotTop + 0.5, plotW - 1, plotH - 1);
  }, [
    active,
    sfft,
    width,
    plotW,
    map,
    overlays,
    minDb,
    maxDb,
    peakHold,
    lensMetrics,
    hoverZone,
    draggingMode,
    vfos,
    selectedVfo,
    draggedVfo,
    effectiveCenterHz,
  ]);

  // Forward wheel events with passive: false so scrolling over the minimap zooms/pans too.
  const wheelCbRef = useRef(onWheelEvent);
  wheelCbRef.current = onWheelEvent;
  const plotWRef = useRef(plotW);
  plotWRef.current = plotW;
  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const handler = (e: WheelEvent) => {
      if (!wheelCbRef.current) return;
      const rect = el.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const frac = Math.min(1, Math.max(0, (x - PAD) / Math.max(1, plotWRef.current)));
      wheelCbRef.current(e, frac);
    };
    el.addEventListener("wheel", handler, { passive: false });
    return () => el.removeEventListener("wheel", handler);
  }, []);

  const localX = (e: PointerEvent<HTMLDivElement>) => e.clientX - e.currentTarget.getBoundingClientRect().left;

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !active || !sfft) return;
    const x = localX(e);
    if (x < PAD || x > PAD + plotW) return;
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Ignore if synthetic event lacks active pointer.
    }
    const zone = minimapHitTest(x, lensMetrics.left, lensMetrics.right);
    const pointerHz = minimapFractionToHz((x - PAD) / plotW, map.loHz, map.hiHz);
    const viewCenterHz = (viewLoHz + viewHiHz) / 2;
    dragRef.current = {
      mode: zone,
      startX: x,
      moved: false,
      grabOffsetHz: zone === "lens" ? pointerHz - viewCenterHz : 0,
      anchorLoHz: map.loHz,
      anchorHiHz: map.hiHz,
      startViewLoHz: viewLoHz,
      startViewHiHz: viewHiHz,
      lastTargetCenterHz: null,
    };
    setDraggingMode(zone);
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!active || !sfft) return;
    const x = localX(e);
    const drag = dragRef.current;
    if (!drag) {
      if (x < PAD || x > PAD + plotW) setHoverZone(null);
      else setHoverZone(minimapHitTest(x, lensMetrics.left, lensMetrics.right));
      return;
    }

    if (!drag.moved && Math.abs(x - drag.startX) < DRAG_PX) return;
    drag.moved = true;

    const frac = (x - PAD) / plotW;
    const pointerHz = drag.anchorLoHz + frac * (drag.anchorHiHz - drag.anchorLoHz);

    if (drag.mode === "left-edge" || drag.mode === "right-edge") {
      const nextView = minimapResizeLens(
        drag.mode === "left-edge" ? "left" : "right",
        pointerHz,
        drag.startViewLoHz,
        drag.startViewHiHz,
        effectiveCenterHz,
        sfft.sampleRateHz,
        sfft.bins.length,
      );
      onResizeLens(nextView);
    } else {
      const targetCenterHz = Math.max(0, pointerHz - drag.grabOffsetHz);
      drag.lastTargetCenterHz = targetCenterHz;
      onScrub(targetCenterHz, "move");
    }
  };

  const finishDrag = (e: PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    dragRef.current = null;
    setDraggingMode(null);
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // Ignore if pointer capture already released.
    }
    if (!drag || !active || e.type === "pointercancel" || e.type === "lostpointercapture") return;

    if (!drag.moved) {
      const x = localX(e);
      if (x >= PAD && x <= PAD + plotW) {
        const targetHz = minimapFractionToHz((x - PAD) / plotW, drag.anchorLoHz, drag.anchorHiHz);
        onJump(targetHz);
      }
      return;
    }

    if ((drag.mode === "lens" || drag.mode === "track") && drag.lastTargetCenterHz !== null) {
      onScrub(drag.lastTargetCenterHz, "end");
      setAnchorCenterHz((prev) =>
        reconcileMinimapAnchor(prev, drag.lastTargetCenterHz ?? effectiveCenterHz, sampleRateHz, MINIMAP_CONTEXT_MULT),
      );
    }
  };

  const onDoubleClick = () => {
    if (!active || !sfft) return;
    setAnchorCenterHz(sfft.centerFreqHz);
    onReset();
  };

  const cursorClass = !active
    ? ""
    : draggingMode === "left-edge" || draggingMode === "right-edge" || hoverZone === "left-edge" || hoverZone === "right-edge"
      ? " full-minimap-resize"
      : draggingMode === "lens" || draggingMode === "track"
        ? " full-minimap-grabbing"
        : hoverZone === "lens"
          ? " full-minimap-grab"
          : " full-minimap-track";

  return (
    <div
      ref={wrapRef}
      className={`full-minimap${cursorClass}`}
      role="region"
      aria-label={tr("full.minimap")}
      data-minimap-lo={Math.round(map.loHz)}
      data-minimap-hi={Math.round(map.hiHz)}
      data-lens-left={Math.round(lensMetrics.left)}
      data-lens-width={Math.round(lensMetrics.right - lensMetrics.left)}
      data-zoom={view.zoom.toFixed(2)}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={finishDrag}
      onPointerCancel={finishDrag}
      onLostPointerCapture={finishDrag}
      onPointerLeave={() => {
        if (!dragRef.current) setHoverZone(null);
      }}
      onDoubleClick={onDoubleClick}
    >
      <canvas ref={canvasRef} className="full-minimap-canvas" />
    </div>
  );
}
