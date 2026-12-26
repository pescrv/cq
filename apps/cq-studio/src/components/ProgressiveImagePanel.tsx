import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import type { SIMG } from "../bridge/types";
import { SimgRowBuffer, type SimgBufferStats } from "../lib/simgBuffer";
import {
  DEFAULT_SIMG_HISTORY_MAX_BYTES,
  DEFAULT_SIMG_HISTORY_MAX_ITEMS,
  clearSimgHistory,
  formatSimgBytes,
  pushSimgCapture,
  removeSimgCapture,
  totalSimgHistoryBytes,
  type SimgCaptureEntry,
} from "../lib/simgHistory";

export interface ProgressiveImagePanelProps {
  /** Receives the function to call with every tile: state would skip tiles arriving together. */
  tileSink: RefObject<((tile: SIMG) => void) | null>;
  connected: boolean;
  onHistoryChange?: (stats: { count: number; bytes: number }) => void;
}

function formatCaptureTime(timestampMs: number): string {
  try {
    return new Date(timestampMs).toISOString().slice(11, 19);
  } catch {
    return "--:--:--";
  }
}

function inferDecoderLabel(channels: number): string {
  if (channels === 3) return "meteor-lrpt";
  return "simg";
}

/**
 * Progressive satellite imagery canvas bound to live `SIMG` tiles.
 * Supports 1-channel grayscale, 3-channel RGB (Meteor-M2 LRPT),
 * and 4-channel RGBA frames without generating any placeholder pixels, plus
 * a bounded in-memory capture history strip for previewing and exporting passes.
 */
export default function ProgressiveImagePanel({
  tileSink,
  connected,
  onHistoryChange,
}: ProgressiveImagePanelProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bufferRef = useRef<SimgRowBuffer>(
    new SimgRowBuffer({ allowOverwrite: true, resetOnFormatChange: true }),
  );
  const [stats, setStats] = useState<SimgBufferStats | null>(null);
  const [history, setHistory] = useState<SimgCaptureEntry[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const selectedCapture = selectedId ? history.find((item) => item.id === selectedId) ?? null : null;
  const historyBytes = totalSimgHistoryBytes(history);

  useEffect(() => {
    onHistoryChange?.({ count: history.length, bytes: historyBytes });
  }, [history.length, historyBytes, onHistoryChange]);

  const captureCurrentToHistory = useCallback((snapshot: SimgBufferStats, idPrefix: string) => {
    const canvas = canvasRef.current;
    if (!canvas || canvas.width <= 0 || canvas.height <= 0) return;
    let dataUrl: string | undefined;
    try {
      dataUrl = canvas.toDataURL("image/png");
    } catch {
      dataUrl = undefined;
    }
    const id = `${idPrefix}-${snapshot.timestampMs}-${snapshot.seq}`;
    setHistory((prev) => {
      const res = pushSimgCapture(
        prev,
        {
          id,
          seq: snapshot.seq,
          width: snapshot.width,
          height: snapshot.height,
          channels: snapshot.channels,
          rowsReceived: snapshot.receivedRows,
          timestampMs: snapshot.timestampMs,
          decoder: inferDecoderLabel(snapshot.channels),
          isFinal: snapshot.isFinal,
          dataUrl,
          // Only the PNG is kept, not the pixels.
          rgbaByteLength: 0,
        },
        {
          maxItems: DEFAULT_SIMG_HISTORY_MAX_ITEMS,
          maxBytes: DEFAULT_SIMG_HISTORY_MAX_BYTES,
        },
      );
      return res.history;
    });
  }, []);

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
    setSelectedId(null);
  }, []);

  useEffect(() => {
    if (!connected) {
      bufferRef.current.resetSeenSeqs();
    }
  }, [connected]);

  const drawTile = useCallback((tile: SIMG) => {
    const buffer = bufferRef.current;
    const previous = buffer.snapshot();
    if (previous && !previous.isFinal && buffer.startsNewImage(tile)) {
      captureCurrentToHistory(previous, "partial");
    }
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

    const nextStats = buffer.snapshot();
    setStats(nextStats);
    if (nextStats && tile.isFinalTile) {
      captureCurrentToHistory(nextStats, "final");
    }
  }, [captureCurrentToHistory]);

  useEffect(() => {
    tileSink.current = drawTile;
    return () => {
      tileSink.current = null;
    };
  }, [tileSink, drawTile]);

  const handleSaveSnapshot = () => {
    if (!stats) return;
    captureCurrentToHistory(stats, "snap");
  };

  const handleExportPng = () => {
    const link = document.createElement("a");
    if (selectedCapture?.dataUrl) {
      link.download = `cq-studio-simg-${selectedCapture.seq}.png`;
      link.href = selectedCapture.dataUrl;
    } else {
      const canvas = canvasRef.current;
      if (!canvas || !stats) return;
      link.download = `cq-studio-simg-${stats.seq}.png`;
      link.href = canvas.toDataURL("image/png");
    }
    document.body.appendChild(link);
    link.click();
    link.remove();
  };

  const handleRemoveCapture = (id: string) => {
    setHistory((prev) => removeSimgCapture(prev, id));
    setSelectedId((curr) => (curr === id ? null : curr));
  };

  const handleClearHistory = () => {
    setHistory(clearSimgHistory());
    setSelectedId(null);
  };

  const canExport = Boolean(selectedCapture?.dataUrl || stats);

  return (
    <section className="panel panel-simg">
      <div className="panel-header">
        <span>Progressive Imagery (SIMG)</span>
        <div className="panel-header-actions">
          <span className="mono muted">
            {selectedCapture
              ? `HIST ${selectedCapture.width}×${selectedCapture.height} · ${selectedCapture.channels}ch · #${selectedCapture.seq}`
              : stats
                ? `${stats.width}×${stats.height} · ${stats.channels}ch · #${stats.seq}${stats.isFinal ? " FINAL" : ""}`
                : "Meteor-M2 LRPT"}
          </span>
          {selectedCapture && (
            <button
              type="button"
              className="btn btn-xs"
              onClick={() => setSelectedId(null)}
              aria-label="Return to live satellite imagery canvas"
            >
              Live
            </button>
          )}
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleSaveSnapshot}
            disabled={!stats}
            aria-label="Save current satellite imagery frame to history"
            title="Snapshot current live canvas into bounded capture history"
          >
            Save
          </button>
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleExportPng}
            disabled={!canExport}
            aria-label="Export satellite imagery as PNG"
            title="Download active SIMG image as PNG"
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
          className={`simg-canvas${stats && !selectedCapture ? "" : " simg-canvas-hidden"}`}
          role="img"
          aria-label={
            stats
              ? `Progressive satellite image ${stats.width} by ${stats.height} pixels, ${stats.channels} channels, sequence ${stats.seq}`
              : "Progressive satellite image canvas awaiting SIMG tiles"
          }
        />
        {selectedCapture?.dataUrl && (
          <img
            src={selectedCapture.dataUrl}
            className="simg-canvas"
            alt={`Saved SIMG capture #${selectedCapture.seq}, ${selectedCapture.width} by ${selectedCapture.height} pixels`}
          />
        )}
        {!stats && !selectedCapture && (
          <div className="simg-empty muted">
            <p>Awaiting live <code>SIMG</code> satellite tiles.</p>
            <p className="mono">
              Listening for <code>meteor-lrpt</code> strip lines…
            </p>
          </div>
        )}
      </div>

      {history.length > 0 && (
        <div className="simg-history" aria-label="SIMG capture history">
          <div className="simg-history-head">
            <span className="mono muted">
              History {history.length}/{DEFAULT_SIMG_HISTORY_MAX_ITEMS} · {formatSimgBytes(historyBytes)}
            </span>
            <button
              type="button"
              className="btn btn-xs"
              onClick={handleClearHistory}
              aria-label="Clear all saved SIMG captures"
            >
              Clear History
            </button>
          </div>
          <div className="simg-history-list">
            {history.map((item) => {
              const active = item.id === selectedId;
              return (
                <div
                  key={item.id}
                  className={`simg-history-item${active ? " simg-history-item-active" : ""}`}
                >
                  <button
                    type="button"
                    className="simg-history-select"
                    onClick={() => setSelectedId(active ? null : item.id)}
                    aria-pressed={active}
                    title={`Preview ${item.decoder} #${item.seq} (${item.width}×${item.height})`}
                  >
                    {item.dataUrl && (
                      <img
                        src={item.dataUrl}
                        alt=""
                        className="simg-history-thumb"
                      />
                    )}
                    <span className="simg-history-meta mono">
                      <span>#{item.seq} {item.decoder}</span>
                      <span className="muted">
                        {item.width}×{item.height} · {formatCaptureTime(item.timestampMs)}
                      </span>
                    </span>
                  </button>
                  <button
                    type="button"
                    className="simg-history-remove"
                    onClick={() => handleRemoveCapture(item.id)}
                    aria-label={`Remove capture #${item.seq}`}
                    title="Remove capture from history"
                  >
                    ×
                  </button>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
}
