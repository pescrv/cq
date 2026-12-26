import { useEffect, useRef, useState } from "react";
import type { MouseEvent } from "react";
import type { ConnectionState, SFFT } from "../bridge/types";

export interface SpectrumWaterfallProps {
  sfft: SFFT | null;
  connectionState: ConnectionState;
  frameCount: number;
  vfoOffsetHz?: number;
  vfoBandwidthHz?: number;
  onTune: (freqHz: number) => void;
}

const LEFT_PAD = 46;
const RIGHT_PAD = 12;
const TOP_PAD = 10;
const AXIS_HEIGHT = 22;
const SPECTRUM_RATIO = 0.42;

/**
 * 256-entry RGB lookup table (deep navy -> teal -> cyan -> amber -> white).
 * Used strictly to color-map live `SFFT` dBFS bins — zero synthetic pixels.
 */
const COLOR_LUT: Uint8Array = (() => {
  const stops: Array<[number, number, number, number]> = [
    [0.0, 6, 10, 18],
    [0.2, 12, 34, 62],
    [0.42, 16, 86, 108],
    [0.64, 34, 178, 170],
    [0.82, 234, 179, 8],
    [0.94, 249, 115, 22],
    [1.0, 255, 251, 235],
  ];
  const lut = new Uint8Array(256 * 3);
  for (let i = 0; i < 256; i += 1) {
    const t = i / 255;
    let a = stops[0];
    let b = stops[stops.length - 1];
    for (let s = 0; s < stops.length - 1; s += 1) {
      if (t >= stops[s][0] && t <= stops[s + 1][0]) {
        a = stops[s];
        b = stops[s + 1];
        break;
      }
    }
    const span = Math.max(1e-6, b[0] - a[0]);
    const k = (t - a[0]) / span;
    lut[i * 3] = Math.round(a[1] + (b[1] - a[1]) * k);
    lut[i * 3 + 1] = Math.round(a[2] + (b[2] - a[2]) * k);
    lut[i * 3 + 2] = Math.round(a[3] + (b[3] - a[3]) * k);
  }
  return lut;
})();

function formatAxisFreqMhz(hz: number): string {
  return `${(hz / 1_000_000).toFixed(3)} MHz`;
}

function formatCursorFreqMhz(hz: number): string {
  return `${(hz / 1_000_000).toFixed(6)} MHz`;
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
  vfoOffsetHz = 0,
  vfoBandwidthHz = 0,
  onTune,
}: SpectrumWaterfallProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wfCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const lastSfftRef = useRef<SFFT | null>(null);

  const [size, setSize] = useState({ width: 960, height: 340 });
  const [cursor, setCursor] = useState<{ freqHz: number; db: number | null } | null>(null);

  const isConnected = connectionState === "connected";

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

  // Clear waterfall buffer when disconnected
  useEffect(() => {
    if (!isConnected && wfCanvasRef.current) {
      const wfCtx = wfCanvasRef.current.getContext("2d");
      if (wfCtx) {
        wfCtx.clearRect(0, 0, wfCanvasRef.current.width, wfCanvasRef.current.height);
      }
      lastSfftRef.current = null;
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
    ctx.fillStyle = "#0b0d10";
    ctx.fillRect(0, 0, width, height);

    const plotW = Math.max(64, width - LEFT_PAD - RIGHT_PAD);
    const specH = Math.max(70, Math.floor((height - TOP_PAD - AXIS_HEIGHT) * SPECTRUM_RATIO));
    const wfTop = TOP_PAD + specH + AXIS_HEIGHT;
    const wfH = Math.max(60, height - wfTop);

    // Subtle grid backdrop even before frames arrive
    ctx.strokeStyle = "#1a2029";
    ctx.lineWidth = 1;
    const gridRows = 4;
    for (let i = 0; i <= gridRows; i += 1) {
      const y = TOP_PAD + (specH / gridRows) * i;
      ctx.beginPath();
      ctx.moveTo(LEFT_PAD, y);
      ctx.lineTo(LEFT_PAD + plotW, y);
      ctx.stroke();
    }

    if (!sfft) {
      return;
    }

    const dbMin = sfft.minDb;
    const dbMax = Math.max(dbMin + 1, sfft.maxDb);
    const dbSpan = dbMax - dbMin;
    const startFreq = sfft.centerFreqHz - sfft.sampleRateHz / 2;
    const endFreq = sfft.centerFreqHz + sfft.sampleRateHz / 2;

    // Roll offscreen waterfall ImageData buffer when a new SFFT frame arrives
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
    if (wfCtx && lastSfftRef.current !== sfft) {
      lastSfftRef.current = sfft;
      // Scroll existing rows down by 1px
      wfCtx.drawImage(wfCanvas, 0, 0, wfIntW, wfIntH - 1, 0, 1, wfIntW, wfIntH - 1);

      const row = wfCtx.createImageData(wfIntW, 1);
      const data = row.data;
      const binCount = sfft.bins.length;
      for (let x = 0; x < wfIntW; x += 1) {
        const binIdx = Math.min(binCount - 1, Math.floor((x / wfIntW) * binCount));
        const val = sfft.bins[binIdx];
        const norm = Math.min(1, Math.max(0, (val - dbMin) / dbSpan));
        const lutIdx = Math.min(255, Math.max(0, Math.round(norm * 255))) * 3;
        const px = x * 4;
        data[px] = COLOR_LUT[lutIdx];
        data[px + 1] = COLOR_LUT[lutIdx + 1];
        data[px + 2] = COLOR_LUT[lutIdx + 2];
        data[px + 3] = 255;
      }
      wfCtx.putImageData(row, 0, 0);
    }

    // dBFS axis labels
    ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.fillStyle = "#8b949e";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= gridRows; i += 1) {
      const y = TOP_PAD + (specH / gridRows) * i;
      const db = dbMax - (dbSpan / gridRows) * i;
      ctx.fillText(`${db.toFixed(0)}`, LEFT_PAD - 6, y);
    }

    // Vertical frequency grid + axis ticks
    const tickCount = 6;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= tickCount; i += 1) {
      const frac = i / tickCount;
      const x = LEFT_PAD + frac * plotW;
      ctx.strokeStyle = i === tickCount / 2 ? "#283545" : "#151a22";
      ctx.beginPath();
      ctx.moveTo(x, TOP_PAD);
      ctx.lineTo(x, TOP_PAD + specH);
      ctx.stroke();

      const freqHz = startFreq + frac * (endFreq - startFreq);
      ctx.fillStyle = i === tickCount / 2 ? "#e6edf3" : "#8b949e";
      if (i === 0) ctx.textAlign = "left";
      else if (i === tickCount) ctx.textAlign = "right";
      else ctx.textAlign = "center";
      ctx.fillText(formatAxisFreqMhz(freqHz), x, TOP_PAD + specH + AXIS_HEIGHT / 2);
    }

    // Active VFO passband overlay
    if (sfft.sampleRateHz > 0) {
      const vfoFreq = sfft.centerFreqHz + vfoOffsetHz;
      const vfoX = LEFT_PAD + ((vfoFreq - startFreq) / sfft.sampleRateHz) * plotW;
      if (vfoBandwidthHz > 0) {
        const bwPx = Math.max(2, (vfoBandwidthHz / sfft.sampleRateHz) * plotW);
        ctx.fillStyle = "rgba(94, 234, 212, 0.12)";
        ctx.fillRect(
          Math.max(LEFT_PAD, vfoX - bwPx / 2),
          TOP_PAD,
          Math.min(bwPx, plotW),
          specH,
        );
      }
      if (vfoX >= LEFT_PAD && vfoX <= LEFT_PAD + plotW) {
        ctx.strokeStyle = "rgba(94, 234, 212, 0.65)";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(vfoX, TOP_PAD);
        ctx.lineTo(vfoX, TOP_PAD + specH);
        ctx.stroke();
      }
    }

    // Spectrum fill + crisp stroke
    const binCount = sfft.bins.length;
    ctx.beginPath();
    ctx.moveTo(LEFT_PAD, TOP_PAD + specH);
    for (let i = 0; i < binCount; i += 1) {
      const x = LEFT_PAD + (i / Math.max(1, binCount - 1)) * plotW;
      const norm = Math.min(1, Math.max(0, (sfft.bins[i] - dbMin) / dbSpan));
      const y = TOP_PAD + specH - norm * specH;
      ctx.lineTo(x, y);
    }
    ctx.lineTo(LEFT_PAD + plotW, TOP_PAD + specH);
    ctx.closePath();
    ctx.fillStyle = "rgba(94, 234, 212, 0.11)";
    ctx.fill();

    ctx.beginPath();
    ctx.strokeStyle = "#5eead4";
    ctx.lineWidth = 1.4;
    for (let i = 0; i < binCount; i += 1) {
      const x = LEFT_PAD + (i / Math.max(1, binCount - 1)) * plotW;
      const norm = Math.min(1, Math.max(0, (sfft.bins[i] - dbMin) / dbSpan));
      const y = TOP_PAD + specH - norm * specH;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();

    // Draw waterfall strip below frequency axis
    ctx.drawImage(wfCanvas, LEFT_PAD, wfTop, plotW, wfH);

    // Frame border between panes
    ctx.strokeStyle = "#252b35";
    ctx.lineWidth = 1;
    ctx.strokeRect(LEFT_PAD, TOP_PAD, plotW, specH);
    ctx.strokeRect(LEFT_PAD, wfTop, plotW, wfH);

    // Waterfall left label
    ctx.save();
    ctx.font = "9px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace";
    ctx.fillStyle = "#8b949e";
    ctx.textAlign = "right";
    ctx.textBaseline = "top";
    ctx.fillText("dBFS", LEFT_PAD - 6, TOP_PAD + 2);
    ctx.fillText("WF", LEFT_PAD - 6, wfTop + 2);
    ctx.restore();
  }, [sfft, size, vfoOffsetHz, vfoBandwidthHz]);

  const computeFreqFromEvent = (e: MouseEvent<HTMLCanvasElement>): { freqHz: number; db: number | null } | null => {
    if (!sfft || sfft.sampleRateHz <= 0) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const plotW = Math.max(64, rect.width - LEFT_PAD - RIGHT_PAD);
    if (x < LEFT_PAD || x > LEFT_PAD + plotW) return null;
    const frac = (x - LEFT_PAD) / plotW;
    const startFreq = sfft.centerFreqHz - sfft.sampleRateHz / 2;
    const freqHz = Math.round(startFreq + frac * sfft.sampleRateHz);

    const specH = Math.max(70, Math.floor((rect.height - TOP_PAD - AXIS_HEIGHT) * SPECTRUM_RATIO));
    let db: number | null = null;
    if (y >= TOP_PAD && y <= TOP_PAD + specH) {
      const dbFrac = 1 - (y - TOP_PAD) / specH;
      db = sfft.minDb + dbFrac * (sfft.maxDb - sfft.minDb);
    }
    return { freqHz, db };
  };

  const handleMouseMove = (e: MouseEvent<HTMLCanvasElement>) => {
    setCursor(computeFreqFromEvent(e));
  };

  const handleClick = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!isConnected) return;
    const hit = computeFreqFromEvent(e);
    if (hit) onTune(hit.freqHz);
  };

  return (
    <section className="panel panel-spectrum">
      <div className="panel-header">
        <span>Spectrum / Waterfall</span>
        <span className="mono muted">
          {cursor ? `${formatCursorFreqMhz(cursor.freqHz)}${cursor.db !== null ? ` · ${cursor.db.toFixed(1)} dBFS` : ""}  |  ` : ""}
          {sfft
            ? `${sfft.binCount} bins · ${(sfft.sampleRateHz / 1_000_000).toFixed(3)} MSPS · frames: ${frameCount}`
            : isConnected
              ? "connected · awaiting SFFT frames"
              : "offline · no live SFFT stream"}
        </span>
      </div>

      <div ref={containerRef} className="spectrum-stage">
        <canvas
          ref={canvasRef}
          className={`spectrum-canvas${sfft && isConnected ? " spectrum-canvas-interactive" : ""}`}
          onMouseMove={handleMouseMove}
          onMouseLeave={() => setCursor(null)}
          onClick={handleClick}
          title={sfft ? "Click anywhere on the spectrum or waterfall to tune" : undefined}
        />

        {(!isConnected || !sfft) && (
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
              --rigctl-port 4532 --json
            </p>
          </div>
        )}
      </div>
    </section>
  );
}
