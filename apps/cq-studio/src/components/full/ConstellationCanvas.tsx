import { useEffect, useRef } from "react";
import type { SCON } from "../../bridge/types";
import "./full-u8.css";

interface ConstellationCanvasProps {
  scon: SCON | null;
}

/**
 * Scatter plot canvas for binary `SCON` constellation frames.
 * Renders only real points from the server; shows an empty state when none have arrived.
 */
export default function ConstellationCanvas({ scon }: ConstellationCanvasProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    if (w < 2 || h < 2) return;

    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    ctx.fillStyle = "#080a0d";
    ctx.fillRect(0, 0, w, h);

    const cx = w / 2;
    const cy = h / 2;
    const radius = Math.max(24, Math.min(w, h) * 0.39);

    // Subtle concentric circles and I/Q axes.
    ctx.strokeStyle = "#252c38";
    ctx.lineWidth = 1;
    for (const scale of [0.5, 1.0]) {
      ctx.beginPath();
      ctx.arc(cx, cy, radius * scale, 0, Math.PI * 2);
      ctx.stroke();
    }

    ctx.beginPath();
    ctx.moveTo(cx - radius * 1.15, cy);
    ctx.lineTo(cx + radius * 1.15, cy);
    ctx.moveTo(cx, cy - radius * 1.15);
    ctx.lineTo(cx, cy + radius * 1.15);
    ctx.stroke();

    ctx.fillStyle = "#6e7888";
    ctx.font = '10px ui-monospace, "SF Mono", Menlo, Consolas, monospace';
    ctx.fillText("+I", cx + radius * 1.05, cy - 4);
    ctx.fillText("+Q", cx + 4, cy - radius * 1.03);

    if (!scon || scon.points.length === 0) return;

    // Auto-normalize radius to at least 1.0 so unnormalized IQ stays visible.
    let maxAbs = 1.0;
    for (const p of scon.points) {
      const m = Math.max(Math.abs(p.i), Math.abs(p.q));
      if (Number.isFinite(m) && m > maxAbs) maxAbs = m;
    }

    ctx.fillStyle = "rgba(56, 189, 248, 0.85)";
    for (const p of scon.points) {
      if (!Number.isFinite(p.i) || !Number.isFinite(p.q)) continue;
      const x = cx + (p.i / maxAbs) * radius;
      const y = cy - (p.q / maxAbs) * radius;
      ctx.fillRect(x - 1.5, y - 1.5, 3, 3);
    }
  }, [scon]);

  return (
    <div className="scon-pane">
      <div className="full-dec-pane-head">
        <span>CONSTELLATION (SCON)</span>
        <span className="mono">
          {scon ? `${scon.count} sym · SNR ${scon.snrDb.toFixed(1)} dB` : "NO SCON"}
        </span>
      </div>
      <div className="scon-canvas-wrap">
        <canvas ref={canvasRef} className="scon-canvas" role="img" aria-label="SCON constellation" />
        {!scon && <div className="scon-empty mono">Awaiting SCON frames</div>}
      </div>
    </div>
  );
}
