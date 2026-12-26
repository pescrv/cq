import { useCallback, useEffect, useRef, useState } from "react";
import type { SIMG } from "../bridge/types";

export interface ProgressiveImagePanelProps {
  tile: SIMG | null;
  connected: boolean;
}

interface ImageStats {
  width: number;
  height: number;
  channels: number;
  tiles: number;
  seq: number;
  timestampMs: number;
  isFinal: boolean;
}

/**
 * Progressive satellite imagery canvas bound to live `SIMG` tiles.
 * Supports 1-channel grayscale (NOAA APT), 3-channel RGB (Meteor-M2 LRPT),
 * and 4-channel RGBA frames without generating any placeholder pixels.
 */
export default function ProgressiveImagePanel({ tile, connected }: ProgressiveImagePanelProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const lastSeqRef = useRef<number | null>(null);
  const [stats, setStats] = useState<ImageStats | null>(null);

  const clearCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (ctx) {
      ctx.clearRect(0, 0, canvas.width, canvas.height);
    }
    canvas.width = 0;
    canvas.height = 0;
    lastSeqRef.current = null;
    setStats(null);
  }, []);

  useEffect(() => {
    if (!connected) {
      lastSeqRef.current = null;
    }
  }, [connected]);

  useEffect(() => {
    if (!tile) return;
    if (lastSeqRef.current === tile.seq) return;
    lastSeqRef.current = tile.seq;

    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const targetW = Math.max(1, tile.width);
    const neededH = Math.max(1, tile.rowIndex + tile.rowCount);

    if (canvas.width !== targetW || canvas.height < neededH) {
      let snapshot: HTMLCanvasElement | null = null;
      if (canvas.width > 0 && canvas.height > 0) {
        snapshot = document.createElement("canvas");
        snapshot.width = canvas.width;
        snapshot.height = canvas.height;
        snapshot.getContext("2d")?.drawImage(canvas, 0, 0);
      }
      canvas.width = targetW;
      canvas.height = Math.max(canvas.height, neededH);
      if (snapshot) {
        ctx.drawImage(snapshot, 0, 0);
      }
    }

    const imgData = ctx.createImageData(tile.width, tile.rowCount);
    const dst = imgData.data;
    const src = tile.pixels;
    const ch = tile.channels;
    const pixelCount = tile.width * tile.rowCount;

    for (let i = 0; i < pixelCount; i += 1) {
      const d = i * 4;
      if (ch === 1) {
        const g = src[i] ?? 0;
        dst[d] = g;
        dst[d + 1] = g;
        dst[d + 2] = g;
        dst[d + 3] = 255;
      } else if (ch === 3) {
        const s = i * 3;
        dst[d] = src[s] ?? 0;
        dst[d + 1] = src[s + 1] ?? 0;
        dst[d + 2] = src[s + 2] ?? 0;
        dst[d + 3] = 255;
      } else {
        const s = i * ch;
        dst[d] = src[s] ?? 0;
        dst[d + 1] = src[s + 1] ?? 0;
        dst[d + 2] = src[s + 2] ?? 0;
        dst[d + 3] = ch >= 4 ? (src[s + 3] ?? 255) : 255;
      }
    }

    ctx.putImageData(imgData, 0, tile.rowIndex);

    setStats((prev) => ({
      width: canvas.width,
      height: canvas.height,
      channels: tile.channels,
      tiles: (prev?.tiles ?? 0) + 1,
      seq: tile.seq,
      timestampMs: tile.timestampMs,
      isFinal: tile.isFinalTile,
    }));
  }, [tile]);

  const handleExportPng = () => {
    const canvas = canvasRef.current;
    if (!canvas || !stats) return;
    const link = document.createElement("a");
    link.download = `cq-studio-simg-${stats.seq}.png`;
    link.href = canvas.toDataURL("image/png");
    link.click();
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
          <button type="button" className="btn btn-xs" onClick={handleExportPng} disabled={!stats}>
            PNG
          </button>
          <button type="button" className="btn btn-xs" onClick={clearCanvas} disabled={!stats}>
            Clear
          </button>
        </div>
      </div>

      <div className="simg-stage">
        <canvas
          ref={canvasRef}
          className={`simg-canvas${stats ? "" : " simg-canvas-hidden"}`}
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
