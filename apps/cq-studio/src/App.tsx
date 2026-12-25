import { useEffect, useRef, useState } from "react";
import { CqBridgeClient } from "./bridge/client";
import type {
  BridgeBinaryFrame,
  BridgeRemoteState,
  ConnectionState,
  DecoderStatus,
  SFFT,
  SMTR,
} from "./bridge/types";

const DEFAULT_WS_URL = "ws://127.0.0.1:5259";

function formatFreqMhz(hz: number | undefined): string {
  if (hz === undefined || !Number.isFinite(hz)) return "—.——— ———— MHz";
  const mhz = (hz / 1_000_000).toFixed(6);
  return `${mhz} MHz`;
}

function formatDb(value: number | undefined, suffix = "dB"): string {
  if (value === undefined || !Number.isFinite(value)) return `— ${suffix}`;
  return `${value.toFixed(1)} ${suffix}`;
}

export default function App() {
  const clientRef = useRef<CqBridgeClient | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  const [wsUrl, setWsUrl] = useState(DEFAULT_WS_URL);
  const [connState, setConnState] = useState<ConnectionState>("disconnected");
  const [connDetail, setConnDetail] = useState<string>("");
  const [engineState, setEngineState] = useState<BridgeRemoteState | null>(null);
  const [lastSfft, setLastSfft] = useState<SFFT | null>(null);
  const [lastSmtr, setLastSmtr] = useState<SMTR | null>(null);
  const [frameCount, setFrameCount] = useState(0);
  const [lastError, setLastError] = useState<string | null>(null);

  useEffect(() => {
    return () => {
      clientRef.current?.disconnect();
    };
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !lastSfft) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const { width, height } = canvas;
    ctx.fillStyle = "#0b0d10";
    ctx.fillRect(0, 0, width, height);

    ctx.strokeStyle = "#1f242c";
    ctx.lineWidth = 1;
    for (let i = 1; i < 4; i += 1) {
      const y = (height / 4) * i;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(width, y);
      ctx.stroke();
    }

    const dbSpan = Math.max(1, lastSfft.maxDb - lastSfft.minDb);
    ctx.strokeStyle = "#5eead4";
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    for (let i = 0; i < lastSfft.bins.length; i += 1) {
      const x = (i / Math.max(1, lastSfft.bins.length - 1)) * width;
      const norm = Math.min(1, Math.max(0, (lastSfft.bins[i] - lastSfft.minDb) / dbSpan));
      const y = height - norm * height;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();
  }, [lastSfft]);

  const handleConnect = () => {
    clientRef.current?.disconnect();
    setLastError(null);

    const client = new CqBridgeClient(
      {
        onConnectionState: (state, detail) => {
          setConnState(state);
          setConnDetail(detail ?? "");
          if (state === "connected") {
            void (async () => {
              try {
                await client.ping();
                const snapshot = await client.getState();
                setEngineState(snapshot);
              } catch (err) {
                setLastError(err instanceof Error ? err.message : String(err));
              }
            })();
          }
        },
        onFrame: (frame: BridgeBinaryFrame) => {
          setFrameCount((n) => n + 1);
          if (frame.magic === "SFFT") setLastSfft(frame);
          if (frame.magic === "SMTR") setLastSmtr(frame);
        },
        onError: (err) => {
          setLastError(err.message);
        },
      },
      { url: wsUrl },
    );

    clientRef.current = client;
    client.connect();
  };

  const handleDisconnect = () => {
    clientRef.current?.disconnect();
    clientRef.current = null;
  };

  const handleStartSource = () => {
    const client = clientRef.current;
    if (!client) return;
    setLastError(null);
    void client
      .startSource()
      .then(() => client.getState())
      .then(setEngineState)
      .catch((err) => setLastError(err instanceof Error ? err.message : String(err)));
  };

  const decoders: DecoderStatus[] = engineState?.decoders ?? [];
  const isConnected = connState === "connected";

  return (
    <div className="shell">
      <header className="topbar">
        <div className="brand">
          <span className="brand-mark">CQ</span>
          <span className="brand-title">Studio</span>
          <span className="badge badge-safety">RX-ONLY</span>
          <span className={`badge badge-${connState}`}>
            {connState.toUpperCase()}
            {connDetail ? ` · ${connDetail}` : ""}
          </span>
        </div>

        <div className="conn-controls">
          <input
            className="url-input"
            type="text"
            value={wsUrl}
            onChange={(e) => setWsUrl(e.target.value)}
            aria-label="cq-sentinel WebSocket URL"
            spellCheck={false}
          />
          {!isConnected ? (
            <button type="button" className="btn btn-primary" onClick={handleConnect}>
              Connect
            </button>
          ) : (
            <>
              <button type="button" className="btn" onClick={handleStartSource}>
                source.start
              </button>
              <button type="button" className="btn" onClick={handleDisconnect}>
                Disconnect
              </button>
            </>
          )}
        </div>
      </header>

      {lastError && (
        <div className="error-strip" role="alert">
          {lastError}
        </div>
      )}

      <main className="grid">
        <section className="panel panel-spectrum">
          <div className="panel-header">
            <span>Spectrum / Waterfall</span>
            <span className="mono muted">
              {lastSfft
                ? `${lastSfft.binCount} bins · ${(lastSfft.sampleRateHz / 1_000_000).toFixed(3)} MSPS · frames: ${frameCount}`
                : "awaiting SFFT binary frames"}
            </span>
          </div>

          <div className="spectrum-stage">
            <canvas ref={canvasRef} className="spectrum-canvas" width={960} height={260} />
            {!lastSfft && (
              <div className="spectrum-empty">
                <p>
                  Connect to <code>cq-sentinel serve</code> — no simulated RF
                </p>
                <p className="muted mono">
                  cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1
                  --rigctl-port 4532 --json
                </p>
              </div>
            )}
          </div>
        </section>

        <section className="panel panel-vfo">
          <div className="panel-header">
            <span>VFO &amp; RF Meter</span>
            <span className="mono muted">{engineState?.selectedSource ?? "no source"}</span>
          </div>

          <div className="vfo-readout mono">{formatFreqMhz(engineState?.centerFreq)}</div>

          <dl className="metrics">
            <div>
              <dt>VFO / Mode</dt>
              <dd className="mono">
                {engineState ? `${engineState.selectedVfo} · ${engineState.radio.mode ?? "—"}` : "—"}
              </dd>
            </div>
            <div>
              <dt>RMS Power</dt>
              <dd className="mono">{formatDb(lastSmtr?.rmsDbfs, "dBFS")}</dd>
            </div>
            <div>
              <dt>VFO SNR</dt>
              <dd className="mono">{formatDb(lastSmtr?.vfoSnrDb, "dB")}</dd>
            </div>
            <div>
              <dt>Peak / Clip</dt>
              <dd className="mono">
                {lastSmtr
                  ? `${lastSmtr.peakMag.toFixed(3)} · ${(lastSmtr.clipRatio * 100).toFixed(2)}%`
                  : "—"}
              </dd>
            </div>
            <div>
              <dt>rigctl</dt>
              <dd className="mono">
                {engineState?.rigctl?.listening
                  ? `${engineState.rigctl.host ?? "127.0.0.1"}:${engineState.rigctl.port ?? 4532}`
                  : "offline"}
              </dd>
            </div>
            <div>
              <dt>TX Interlock</dt>
              <dd className="mono">
                {engineState?.tx ? `${engineState.tx.backend} (${engineState.tx.armed ? "ARMED" : "SAFE"})` : "—"}
              </dd>
            </div>
          </dl>
        </section>

        <section className="panel panel-decoders">
          <div className="panel-header">
            <span>Decoders</span>
            <span className="mono muted">{decoders.length} registered</span>
          </div>

          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Module</th>
                  <th>Instance</th>
                  <th>Status</th>
                </tr>
              </thead>
              <tbody>
                {decoders.length === 0 ? (
                  <tr>
                    <td colSpan={3} className="empty-row muted">
                      No decoder snapshot yet. Connect and fetch <code>engine.getState</code>.
                    </td>
                  </tr>
                ) : (
                  decoders.map((dec) => (
                    <tr key={dec.instance}>
                      <td className="mono">{dec.module}</td>
                      <td className="mono muted">{dec.instance}</td>
                      <td>
                        <span className={`pill ${dec.enabled ? "pill-on" : "pill-off"}`}>
                          {dec.enabled ? "ENABLED" : "IDLE"}
                        </span>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </section>
      </main>
    </div>
  );
}
