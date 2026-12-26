import { useCallback, useEffect, useRef, useState } from "react";
import type { SIMG } from "../bridge/types";
import { SimgRowBuffer, type SimgBufferStats } from "../lib/simgBuffer";

export interface ProgressiveImagePanelProps {
  tile: SIMG | null;
  connected: boolean;
}

/**
 * Progressive satellite imagery canvas bound to live `SIMG` tiles.
 * Supports 1-channel grayscale (NOAA APT), 3-channel RGB (Meteor-M2 LRPT),
 * and 4-channel RGBA frames without generating any placeholder pixels.
 */
export default function ProgressiveImagePanel({ tile, connected }: ProgressiveImagePanelProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bufferRef = useRef<SimgRowBuffer>(
    new SimgRowBuffer({ allowOverwrite: true, resetOnFormatChange: true }),
  );
  const [stats, setStats] = useState<SimgBufferStats | null>(null);

  const clearCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (canvas) {
      const ctx = canvas.getContext("2d");
      if (ctx) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
      }
      canvas.width = 0;
      canvas.height = 0;
    }
    bufferRef.current.reset();
    setStats(null);
  }, []);

  useEffect(() => {
    if (!connected) {
      bufferRef.current.resetSeenSeqs();
    }
  }, [connected]);

  useEffect(() => {
    if (!tile) return;
    const buffer = bufferRef.current;
    const result = buffer.push(tile);
    if (!result.accepted) return;

    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const resized =
      result.didReset || canvas.width !== result.width || canvas.height !== result.height;
    if (resized) {
      canvas.width = result.width;
      canvas.height = result.height;
      const fullImg = ctx.createImageData(result.width, result.height);
      fullImg.data.set(buffer.rgba);
      ctx.putImageData(fullImg, 0, 0);
    } else {
      const rowStride = result.width * 4;
      const start = result.rowIndex * rowStride;
      const end = (result.rowIndex + result.rowCount) * rowStride;
      const sliceImg = ctx.createImageData(result.width, result.rowCount);
      sliceImg.data.set(buffer.rgba.subarray(start, end));
      ctx.putImageData(sliceImg, 0, result.rowIndex);
    }

    setStats(buffer.snapshot());
  }, [tile]);

  const handleExportPng = () => {
    const canvas = canvasRef.current;
    if (!canvas || !stats) return;
    const link = document.createElement("a");
    link.download = `cq-studio-simg-${stats.seq}.png`;
    link.href = canvas.toDataURL("image/png");
    document.body.appendChild(link);
    link.click();
    link.remove();
  };

  return (
    <section className="panel panel-simg">
      <div className="panel-header">
        <span>Progressive Imagery (SIMG)</span>
        <div className="panel-header-actions">
          <span className="mono muted">
            {stats
              ? `${stats.width}×${stats.height} · ${stats.channels}ch · #${stats.seq}${stats.isFinal ? " FINAL" : ""}`
              : "NOAA APT / Meteor-M2 LRPT"}
          </span>
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleExportPng}
            disabled={!stats}
            aria-label="Export satellite imagery as PNG"
            title="Download live SIMG canvas snapshot as PNG"
          >
            Export PNG
          </button>
          <button
            type="button"
            className="btn btn-xs"
            onClick={clearCanvas}
            disabled={!stats}
            aria-label="Clear satellite imagery canvas"
          >
            Clear
          </button>
        </div>
      </div>

      <div className="simg-stage">
        <canvas
          ref={canvasRef}
          className={`simg-canvas${stats ? "" : " simg-canvas-hidden"}`}
          role="img"
          aria-label={
            stats
              ? `Progressive satellite image ${stats.width} by ${stats.height} pixels, ${stats.channels} channels, sequence ${stats.seq}`
              : "Progressive satellite image canvas awaiting SIMG tiles"
          }
        />
        {!stats && (
          <div className="simg-empty muted">
            <p>Awaiting live <code>SIMG</code> satellite tiles.</p>
            <p className="mono">
              Enable <code>noaa-apt</code> or <code>meteor-lrpt</code> to receive strip lines.
            </p>
          </div>
        )}
      </div>
    </section>
  );
}
