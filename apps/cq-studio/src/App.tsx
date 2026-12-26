import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CqBridgeClient } from "./bridge/client";
import type {
  BridgeBinaryFrame,
  BridgeRemoteState,
  BridgeRpcEvent,
  ConnectionState,
  DecoderEventRow,
  DecoderStatus,
  DemodMode,
  SFFT,
  SIMG,
  SMTR,
} from "./bridge/types";
import AdsbRadar from "./components/AdsbRadar";
import BookmarksPanel from "./components/BookmarksPanel";
import DecoderPanel from "./components/DecoderPanel";
import DiagnosticsBar from "./components/DiagnosticsBar";
import ProgressiveImagePanel from "./components/ProgressiveImagePanel";
import SettingsModal from "./components/SettingsModal";
import SMeter from "./components/SMeter";
import SpectrumWaterfall from "./components/SpectrumWaterfall";
import ThemeControl from "./components/ThemeControl";
import VfoControls from "./components/VfoControls";
import { useAudioPlayer } from "./hooks/useAudioPlayer";
import { parseAdsbReport, updateAircraftTracks, type AircraftTracks } from "./lib/adsbRadar";
import type { BookmarkEntry } from "./lib/bookmarks";
import {
  classifyLatencyHealth,
  formatAudioStatus,
  formatConnectionBadgeLabel,
  formatUptime,
  parseRetryDelayMs,
} from "./lib/connectionHealth";
import { activeVisualDecoders } from "./lib/decoderFilter";
import { decodersToStop, planDecoder, type ReceiverSettings } from "./lib/decoderPlan";
import { formatByteRate } from "./lib/exportFormat";
import { computeSteppedFrequency, resolveStudioShortcut } from "./lib/keyboard";
import {
  SpectrumAverager,
  findStations,
  nextStation,
  seekGuardHz,
  seekHops,
} from "./lib/seek";
import {
  DEFAULT_SYNC_RATE_HZ,
  SYNC_RATE_PRESETS,
  computeSyncIntervalMs,
  shouldSendSync,
  type SyncRateHz,
} from "./lib/syncLoop";
import { DEFAULT_TUNING_STEP_HZ, formatStepLabel } from "./lib/tuningSteps";
import {
  buildDiagnosticsSnapshot,
  type SimgHistoryDiagnostics,
} from "./lib/sessionDiagnostics";
import {
  formatSimulatedBannerText,
  isSimulatedEngineState,
} from "./lib/simulation";
import {
  getWsEndpointPresets,
  matchWsEndpointPreset,
  resolveDefaultWsUrl,
  validateWsUrl,
} from "./lib/wsUrl";

/** How long a seek waits for settled spectrum lines on one frequency. */
const SEEK_FRAME_TIMEOUT_MS = 4000;
const MAX_DECODER_EVENTS = 200;

function extractEventRow(ev: BridgeRpcEvent): DecoderEventRow {
  const data = (typeof ev.data === "object" && ev.data !== null ? ev.data : {}) as Record<
    string,
    unknown
  >;
  const decoderId =
    typeof data.decoder === "string"
      ? data.decoder
      : typeof data.module === "string"
        ? data.module
        : ev.event;
  const freqHz =
    typeof data.freqHz === "number" && Number.isFinite(data.freqHz)
      ? data.freqHz
      : typeof data.freq === "number" && Number.isFinite(data.freq)
        ? data.freq
        : undefined;
  const snrDb =
    typeof data.snrDb === "number" && Number.isFinite(data.snrDb)
      ? data.snrDb
      : typeof data.snr === "number" && Number.isFinite(data.snr)
        ? data.snr
        : undefined;
  const message =
    typeof data.callsign === "string"
      ? `${data.callsign}${typeof data.summary === "string" ? ` · ${data.summary}` : ""}`
      : typeof data.message === "string"
        ? // Time and frequency have their own columns.
          data.message.replace(/^\S+Z\s+\d+ Hz\s+/, "")
        : typeof data.summary === "string"
          ? data.summary
          : typeof data.payload === "string"
            ? data.payload
            : JSON.stringify(ev.data).slice(0, 120);
  const ts =
    typeof data.timestampMs === "number" && Number.isFinite(data.timestampMs)
      ? data.timestampMs
      : Date.now();
  return {
    id: `${ev.event}-${ts}-${Math.random().toString(36).slice(2, 8)}`,
    timestampMs: ts,
    decoderId,
    freqHz,
    message,
    snrDb,
    source: "event",
    simulated: data.simulated === true,
  };
}

export default function App() {
  const clientRef = useRef<CqBridgeClient | null>(null);
  const urlInputRef = useRef<HTMLInputElement | null>(null);
  const isSimulatedRef = useRef(false);
  const bytesWindowRef = useRef(0);
  const lastSampleMsRef = useRef(0);
  const audio = useAudioPlayer();

  const wsPresets = useMemo(() => getWsEndpointPresets(), []);
  const [wsUrl, setWsUrl] = useState(() => resolveDefaultWsUrl());
  const selectedPreset = matchWsEndpointPreset(wsUrl, wsPresets);
  const [connState, setConnState] = useState<ConnectionState>("disconnected");
  const [connDetail, setConnDetail] = useState<string>("");
  const [pingRttMs, setPingRttMs] = useState<number | null>(null);
  const [connectedAtMs, setConnectedAtMs] = useState<number | null>(null);
  const [uptimeMs, setUptimeMs] = useState<number | null>(null);
  const [retryDeadlineMs, setRetryDeadlineMs] = useState<number | null>(null);
  const [retryRemainingMs, setRetryRemainingMs] = useState<number | null>(null);
  const [bytesPerSec, setBytesPerSec] = useState(0);
  const [engineState, setEngineState] = useState<BridgeRemoteState | null>(null);
  const [lastSfft, setLastSfft] = useState<SFFT | null>(null);
  const [lastSmtr, setLastSmtr] = useState<SMTR | null>(null);
  const simgSinkRef = useRef<((tile: SIMG) => void) | null>(null);
  const [decoderEvents, setDecoderEvents] = useState<DecoderEventRow[]>([]);
  const [simgHistoryStats, setSimgHistoryStats] = useState<SimgHistoryDiagnostics>({
    count: 0,
    bytes: 0,
  });
  const [aircraft, setAircraft] = useState<AircraftTracks>(() => new Map());
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [frameCount, setFrameCount] = useState(0);
  const [thinStream, setThinStream] = useState(false);
  const [syncRateHz, setSyncRateHz] = useState<SyncRateHz>(DEFAULT_SYNC_RATE_HZ);
  const [waterfallFrozen, setWaterfallFrozen] = useState(false);
  const [stepHz, setStepHz] = useState(DEFAULT_TUNING_STEP_HZ);
  const [bookmarkFormOpen, setBookmarkFormOpen] = useState(false);
  const [lastError, setLastError] = useState<string | null>(null);
  const [seekDirection, setSeekDirection] = useState<-1 | 1 | null>(null);
  const averagerRef = useRef(new SpectrumAverager());
  const seekCancelRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      clientRef.current?.disconnect();
    };
  }, []);

  const measurePing = useCallback(async (client: CqBridgeClient) => {
    const start = performance.now();
    await client.ping();
    if (clientRef.current !== client) return;
    setPingRttMs(Math.max(0, Math.round(performance.now() - start)));
  }, []);

  useEffect(() => {
    if (connState !== "connected") {
      bytesWindowRef.current = 0;
      setBytesPerSec(0);
      setConnectedAtMs(null);
      setUptimeMs(null);
      return;
    }

    const startMs = Date.now();
    setConnectedAtMs(startMs);
    setUptimeMs(0);

    lastSampleMsRef.current = performance.now();
    const rateTimer = window.setInterval(() => {
      const now = performance.now();
      const elapsedSec = Math.max((now - lastSampleMsRef.current) / 1000, 0.25);
      const bytes = bytesWindowRef.current;
      bytesWindowRef.current = 0;
      lastSampleMsRef.current = now;
      setBytesPerSec(bytes / elapsedSec);
      setUptimeMs(Math.max(0, Date.now() - startMs));
    }, 1000);

    const pingTimer = window.setInterval(() => {
      const client = clientRef.current;
      if (!client) return;
      void measurePing(client).catch(() => {
        // Keep last RTT until connection state transitions or next ping succeeds.
      });
    }, 5000);

    return () => {
      window.clearInterval(rateTimer);
      window.clearInterval(pingTimer);
    };
  }, [connState, measurePing]);

  useEffect(() => {
    if (connState !== "reconnecting") {
      setRetryDeadlineMs(null);
      setRetryRemainingMs(null);
      return;
    }
    const delayMs = parseRetryDelayMs(connDetail);
    if (delayMs === null) {
      setRetryDeadlineMs(null);
      setRetryRemainingMs(null);
      return;
    }
    const deadline = Date.now() + delayMs;
    setRetryDeadlineMs(deadline);
    setRetryRemainingMs(delayMs);

    const timer = window.setInterval(() => {
      setRetryRemainingMs(Math.max(0, deadline - Date.now()));
    }, 200);

    return () => window.clearInterval(timer);
  }, [connState, connDetail]);

  const refreshState = useCallback(async (client: CqBridgeClient) => {
    try {
      const snapshot = await client.getState();
      setEngineState(snapshot);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const handleConnect = () => {
    clientRef.current?.disconnect();
    setLastError(null);

    const validatedUrl = validateWsUrl(wsUrl);
    if (!validatedUrl) {
      setConnState("error");
      setConnDetail("invalid URL");
      setLastError(`Invalid WebSocket URL "${wsUrl}". Use ws:// or wss://.`);
      return;
    }

    const client = new CqBridgeClient(
      {
        onConnectionState: (state, detail) => {
          if (clientRef.current !== client) return;
          setConnState(state);
          setConnDetail(detail ?? "");
          if (state === "connected") {
            void (async () => {
              try {
                await measurePing(client);
                if (clientRef.current !== client) return;
                await refreshState(client);
              } catch (err) {
                if (clientRef.current !== client) return;
                setLastError(err instanceof Error ? err.message : String(err));
              }
            })();
          }
          if (state === "disconnected") {
            bytesWindowRef.current = 0;
            setBytesPerSec(0);
            setPingRttMs(null);
            setEngineState(null);
            setLastSfft(null);
            setLastSmtr(null);
            setAircraft(new Map());
            audio.reset();
          }
        },
        onBinaryBytes: (byteLength: number) => {
          if (clientRef.current !== client) return;
          bytesWindowRef.current += byteLength;
        },
        onFrame: (frame: BridgeBinaryFrame) => {
          if (clientRef.current !== client) return;
          setFrameCount((n) => n + 1);
          switch (frame.magic) {
            case "SFFT":
              setLastSfft(frame);
              averagerRef.current.push(frame);
              break;
            case "SMTR":
              setLastSmtr(frame);
              break;
            case "SAUD":
              audio.pushFrame(frame);
              break;
            case "SIMG":
              simgSinkRef.current?.(frame);
              break;
            case "SCON": {
              const row: DecoderEventRow = {
                id: `scon-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
                timestampMs: Date.now(),
                decoderId: "scon",
                message: `${frame.count} I/Q symbols (flags 0x${frame.flags.toString(16)})`,
                snrDb: frame.snrDb,
                source: "scon",
                simulated: isSimulatedRef.current,
              };
              setDecoderEvents((prev) => [row, ...prev].slice(0, MAX_DECODER_EVENTS));
              break;
            }
          }
        },
        onEvent: (ev: BridgeRpcEvent) => {
          if (clientRef.current !== client) return;
          // The server disabled a decoder on its own (retune, stop, source error).
          if (ev.event === "decoder.status") void refreshState(client);
          const report = ev.event === "decoder.frame" ? parseAdsbReport(ev.data) : null;
          if (report) setAircraft((prev) => updateAircraftTracks(prev, report, Date.now()));
          const row = extractEventRow(ev);
          setDecoderEvents((prev) => [row, ...prev].slice(0, MAX_DECODER_EVENTS));
        },
        onError: (err) => {
          if (clientRef.current !== client) return;
          setLastError(err.message);
        },
      },
      { url: validatedUrl },
    );

    clientRef.current = client;
    client.connect();
  };

  const handleDisconnect = () => {
    clientRef.current?.disconnect();
    clientRef.current = null;
    audio.setEnabled(false);
  };

  const runRpc = useCallback(
    (action: (client: CqBridgeClient) => Promise<unknown>, refresh = true) => {
      const client = clientRef.current;
      if (!client) return;
      setLastError(null);
      void action(client)
        .then(() => {
          if (refresh) return refreshState(client);
          return undefined;
        })
        .catch((err) => setLastError(err instanceof Error ? err.message : String(err)));
    },
    [refreshState],
  );

  const handleStartSource = () => runRpc((c) => c.startSource());
  const handleStopSource = () => runRpc((c) => c.stopSource());

  /** Receiver settings from before the first decoder retuned it. */
  const beforeDecodersRef = useRef<ReceiverSettings | null>(null);

  /** The user tuned away from the decoders' spectrum: undo their gain, keep the new frequency. */
  const leaveDecoders = useCallback(
    async (client: CqBridgeClient, freqHz: number) => {
      const before = beforeDecodersRef.current;
      const span = engineState?.sampleRate ?? 0;
      if (!before || Math.abs(freqHz - (engineState?.centerFreq ?? 0)) < span / 2) return;
      beforeDecodersRef.current = null;
      if (before.gain) await client.setSourceParam(before.gain.key, before.gain.value);
    },
    [engineState?.centerFreq, engineState?.sampleRate],
  );

  const handleTune = useCallback(
    (freqHz: number) => {
      seekCancelRef.current?.();
      runRpc(async (c) => {
        await c.tune(freqHz, engineState?.selectedVfo);
        await leaveDecoders(c, freqHz);
      });
    },
    [runRpc, leaveDecoders, engineState?.selectedVfo],
  );

  const handleSetMode = useCallback(
    (mode: DemodMode) => {
      runRpc((c) => c.setRadioMode(mode, engineState?.radio.instance));
    },
    [runRpc, engineState?.radio.instance],
  );

  const handleSelectBookmark = useCallback(
    (entry: BookmarkEntry) => {
      const client = clientRef.current;
      if (!client) return;
      seekCancelRef.current?.();
      setLastError(null);
      void client
        .tune(entry.freqHz, engineState?.selectedVfo)
        .then(() => client.setRadioMode(entry.mode, engineState?.radio.instance))
        .then(() => leaveDecoders(client, entry.freqHz))
        .then(() => refreshState(client))
        .catch((err) => setLastError(err instanceof Error ? err.message : String(err)));
    },
    [engineState?.selectedVfo, engineState?.radio.instance, leaveDecoders, refreshState],
  );

  const handleSetSquelch = (enabled: boolean, levelDb: number) => {
    runRpc((c) => c.setSquelch(enabled, levelDb, engineState?.radio.instance));
  };

  const handleSetGain = (key: string, gainDb: number) => {
    runRpc((c) => c.setSourceParam(key, gainDb, engineState?.selectedSource), false);
  };

  const handleToggleThinStream = (enabled: boolean) => {
    setThinStream(enabled);
    if (clientRef.current && connState === "connected") {
      runRpc(
        (c) =>
          c.configureFrontend(
            enabled ? { fftSize: 1024, fftRate: 15 } : { fftSize: 2048, fftRate: 30 },
          ),
        false,
      );
    }
  };

  const handleToggleAudio = (enabled: boolean) => {
    audio.setEnabled(enabled);
    runRpc((c) => c.configureAudio(enabled, engineState?.selectedVfo), false);
  };

  const restoreReceiver = async (client: CqBridgeClient) => {
    const before = beforeDecodersRef.current;
    beforeDecodersRef.current = null;
    if (!before) return;
    await client.tune(before.freqHz, engineState?.selectedVfo);
    if (before.gain) await client.setSourceParam(before.gain.key, before.gain.value);
  };

  const handleToggleDecoder = (dec: DecoderStatus, onVfo = false) => {
    seekCancelRef.current?.();
    const state = engineState;
    if (!state) return;
    const decoders = state.decoders ?? [];
    runRpc(async (c) => {
      try {
        if (dec.enabled) {
          await c.setDecoderEnabled(dec.instance, false);
          if (!decoders.some((d) => d.enabled && d.instance !== dec.instance)) await restoreReceiver(c);
          return;
        }
        const plan = planDecoder(dec, state, onVfo);
        if (plan.tuneHz !== null) {
          for (const other of decodersToStop(decoders, plan.tuneHz, plan.sampleRateHz)) {
            await c.setDecoderEnabled(other, false);
          }
          beforeDecodersRef.current ??= plan.before;
          await c.tune(plan.tuneHz, state.selectedVfo);
          const gain = plan.gain ?? beforeDecodersRef.current.gain;
          if (gain) await c.setSourceParam(gain.key, gain.value);
        }
        try {
          await c.setDecoderEnabled(dec.instance, true, plan.decodeHz ?? undefined);
        } catch (err) {
          if (plan.tuneHz !== null) await restoreReceiver(c);
          throw err;
        }
      } finally {
        await refreshState(c);
      }
    }, false);
  };

  const isConnected = connState === "connected";
  const isSourceRunning = Boolean(engineState?.running);
  const isSimulated = isSimulatedEngineState(engineState);
  isSimulatedRef.current = isSimulated;

  useEffect(() => {
    const intervalMs = computeSyncIntervalMs(syncRateHz);
    if (
      intervalMs === null ||
      !shouldSendSync({
        connected: isConnected,
        running: isSourceRunning,
        frozen: waterfallFrozen,
      })
    ) {
      return;
    }

    const timer = window.setInterval(() => {
      const client = clientRef.current;
      if (!client) return;
      client.sendSync();
    }, intervalMs);

    return () => window.clearInterval(timer);
  }, [isConnected, isSourceRunning, waterfallFrozen, syncRateHz]);

  // Keeps the per-decoder message counters current.
  const anyDecoderEnabled = (engineState?.decoders ?? []).some((d) => d.enabled);
  useEffect(() => {
    if (!isConnected || !anyDecoderEnabled) return;
    const timer = window.setInterval(() => {
      if (clientRef.current) void refreshState(clientRef.current);
    }, 3000);
    return () => window.clearInterval(timer);
  }, [isConnected, anyDecoderEnabled, refreshState]);

  const latencyTier = classifyLatencyHealth(pingRttMs);
  const connBadgeLabel = formatConnectionBadgeLabel(
    connState,
    connDetail,
    retryDeadlineMs !== null ? retryRemainingMs : null,
  );
  const audioStatus = formatAudioStatus({
    enabled: audio.enabled,
    muted: audio.muted,
    sampleRateHz: audio.sampleRateHz,
    queuedMs: audio.queuedMs,
    underruns: audio.underruns,
  });
  const activeVfo = engineState?.vfos.find((v) => v.name === engineState.selectedVfo);
  const centerFreq = engineState?.centerFreq;
  const visuals = activeVisualDecoders(engineState?.decoders ?? []);
  const activeMode = (engineState?.radio.mode?.toUpperCase() ?? "NFM") as DemodMode;
  const totalDecoderCount = engineState?.decoders?.length ?? 0;
  const activeDecoderCount = useMemo(
    () => (engineState?.decoders ?? []).filter((d) => d.enabled).length,
    [engineState?.decoders],
  );
  const handleSimgHistoryChange = useCallback((stats: SimgHistoryDiagnostics) => {
    setSimgHistoryStats((prev) =>
      prev.count === stats.count && prev.bytes === stats.bytes ? prev : stats,
    );
  }, []);
  const diagnosticsSnapshot = useMemo(
    () =>
      buildDiagnosticsSnapshot({
        endpointUrl: wsUrl,
        connectionState: connState,
        connectionDetail: connDetail,
        pingRttMs,
        bytesPerSec,
        uptimeMs,
        thinStream,
        frameCount,
        audio: {
          enabled: audio.enabled,
          muted: audio.muted,
          sampleRateHz: audio.sampleRateHz,
          queuedMs: audio.queuedMs,
          underruns: audio.underruns,
        },
        centerFreqHz: centerFreq ?? null,
        mode: engineState?.radio.mode ?? null,
        selectedSource: engineState?.selectedSource ?? null,
        running: engineState ? engineState.running : null,
        simulated: isSimulated,
        activeDecoderCount,
        totalDecoderCount,
        decoderEventCount: decoderEvents.length,
        simgHistory: simgHistoryStats,
        userAgent: typeof navigator !== "undefined" ? navigator.userAgent : null,
        viewport:
          typeof window !== "undefined"
            ? { width: window.innerWidth, height: window.innerHeight }
            : null,
      }),
    [
      activeDecoderCount,
      audio.enabled,
      audio.muted,
      audio.queuedMs,
      audio.sampleRateHz,
      audio.underruns,
      bytesPerSec,
      centerFreq,
      connDetail,
      connState,
      decoderEvents.length,
      engineState,
      frameCount,
      isSimulated,
      pingRttMs,
      simgHistoryStats,
      thinStream,
      totalDecoderCount,
      uptimeMs,
      wsUrl,
    ],
  );

  /** Tune to the next station, moving on through the band when the visible span has no more. */
  const handleSeek = async (direction: -1 | 1) => {
    const client = clientRef.current;
    if (!client || !engineState?.running || centerFreq === undefined) return;
    // A second press stops a running seek.
    if (seekCancelRef.current) {
      seekCancelRef.current();
      return;
    }
    let cancelled = false;
    seekCancelRef.current = () => {
      cancelled = true;
    };
    setSeekDirection(direction);
    setLastError(null);
    const averager = averagerRef.current;
    const averageAt = async (centerHz: number | null) => {
      const deadline = Date.now() + SEEK_FRAME_TIMEOUT_MS;
      while (!cancelled && clientRef.current === client && Date.now() < deadline) {
        const avg = averager.average();
        if (avg && (centerHz === null || Math.abs(avg.centerFreqHz - centerHz) < 1)) return avg;
        await new Promise((resolve) => window.setTimeout(resolve, 50));
      }
      return null;
    };
    const vfo = engineState.selectedVfo;
    const offsetHz = activeVfo?.offset ?? 0;
    const mode = engineState.radio.mode ?? "NFM";
    const guardHz = seekGuardHz(mode, activeVfo?.bandwidth ?? engineState.radio.bandwidth ?? 0);
    const decoding = (engineState.decoders ?? []).some((d) => d.enabled);
    const startHz = centerFreq;
    let moved = false;
    try {
      const here = await averageAt(null);
      if (!here) {
        if (!cancelled) setLastError("Seek: no spectrum is arriving.");
        return;
      }
      let target = nextStation(findStations(here, mode), startHz + offsetHz, direction, guardHz);
      // Moving the receiver would stop active decoders, so then only the visible span counts.
      const hops = decoding ? [] : seekHops(mode, startHz, here.sampleRateHz, direction);
      for (const centerHz of hops) {
        if (target !== null || cancelled) break;
        moved = true;
        await client.tune(centerHz, vfo);
        const span = await averageAt(centerHz);
        if (!span) break;
        const edge = direction > 0 ? -Infinity : Infinity;
        target = nextStation(
          findStations(span, mode).filter((f) => Math.abs(f - startHz - offsetHz) > guardHz),
          edge,
          direction,
          guardHz,
        );
      }
      if (cancelled) return;
      if (target !== null) {
        await client.tune(target - offsetHz, vfo);
      } else {
        if (moved) await client.tune(startHz, vfo);
        setLastError(decoding ? "Seek: no other signal in view." : "Seek: no other signal found.");
      }
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    } finally {
      seekCancelRef.current = null;
      setSeekDirection(null);
      if (clientRef.current === client) await refreshState(client);
    }
  };

  useEffect(() => {
    const onKeyDown = (ev: globalThis.KeyboardEvent) => {
      // The modal owns the keyboard (and its native Escape) while open.
      if (settingsOpen) return;
      const action = resolveStudioShortcut(ev);
      if (!action) return;

      if (action.type === "escape") {
        let handled = false;
        if (bookmarkFormOpen) {
          setBookmarkFormOpen(false);
          handled = true;
        }
        if (lastError) {
          setLastError(null);
          handled = true;
        }
        const active = document.activeElement;
        if (active instanceof HTMLElement && active !== document.body) {
          active.blur();
          handled = true;
        }
        if (handled) {
          ev.preventDefault();
        }
        return;
      }

      if (action.type === "toggle_mute") {
        ev.preventDefault();
        audio.setMuted(!audio.muted);
        return;
      }

      // A focused control (e.g. the VFO readout) may already have handled the arrow.
      if (ev.defaultPrevented) return;

      if (action.type === "seek") {
        if (!isConnected || centerFreq === undefined) return;
        ev.preventDefault();
        void handleSeek(action.direction);
        return;
      }

      if (action.type === "step_freq") {
        if (!isConnected || centerFreq === undefined) return;
        const next = computeSteppedFrequency(centerFreq, action.direction, stepHz, false);
        if (next !== null) {
          ev.preventDefault();
          handleTune(next);
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    activeVfo?.bandwidth,
    activeVfo?.offset,
    audio,
    bookmarkFormOpen,
    engineState?.radio.bandwidth,
    settingsOpen,
    centerFreq,
    engineState,
    handleTune,
    isConnected,
    lastError,
    stepHz,
  ]);

  return (
    <div className={`shell${isSimulated ? " shell-simulated" : ""}`}>
      <header className="topbar">
        <div className="brand">
          <img className="brand-mark" src="./cq-mark.svg" alt="CQ" width={28} height={28} />
          <span className="brand-title">Studio</span>
          {isSimulated && (
            <span
              className="badge badge-simulated"
              role="status"
              title="Connected backend is using the synthetic IQ simulator (--device sim)"
            >
              SIMULATED
            </span>
          )}
          {thinStream && <span className="badge badge-thin">THIN</span>}
          <span
            className={`badge badge-${connState}`}
            aria-live="polite"
            title={
              connectedAtMs !== null
                ? `Connected for ${formatUptime(uptimeMs)}`
                : connDetail || undefined
            }
          >
            {connBadgeLabel}
          </span>
          {isConnected && (
            <>
              <span
                className={`badge badge-metric badge-health-${latencyTier}`}
                title={`bridge.ping round-trip latency (${latencyTier})`}
              >
                RTT {pingRttMs !== null ? `${pingRttMs} ms` : "—"}
              </span>
              <span
                className="badge badge-metric"
                title="WebSocket connection uptime"
              >
                UP {formatUptime(uptimeMs)}
              </span>
              <span
                className="badge badge-metric"
                title="Binary WebSocket stream throughput (Thin-Stream / SFFT / SAUD / SIMG)"
              >
                {thinStream ? "THIN " : "STREAM "}
                {formatByteRate(bytesPerSec)}
              </span>
            </>
          )}
          {(audio.enabled || audio.sampleRateHz !== null) && (
            <span
              className={`badge badge-audio-${audioStatus.tier}`}
              title={audioStatus.detail}
            >
              {audioStatus.label}
            </span>
          )}
        </div>

        <div className="conn-controls">
          <select
            className="select-mono preset-select"
            value={selectedPreset}
            onChange={(e) => {
              const chosen = wsPresets.find((p) => p.id === e.target.value);
              if (!chosen) return;
              if (chosen.url) {
                setWsUrl(chosen.url);
              } else {
                urlInputRef.current?.focus();
                urlInputRef.current?.select();
              }
            }}
            aria-label="WebSocket endpoint preset"
            disabled={isConnected}
          >
            {wsPresets.map((preset) => (
              <option key={preset.id} value={preset.id}>
                {preset.label}
              </option>
            ))}
          </select>
          <input
            ref={urlInputRef}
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
              {engineState?.running ? (
                <button type="button" className="btn" onClick={handleStopSource}>
                  Stop
                </button>
              ) : (
                <button type="button" className="btn btn-primary" onClick={handleStartSource}>
                  Start
                </button>
              )}
              <button type="button" className="btn" onClick={handleDisconnect}>
                Disconnect
              </button>
            </>
          )}
          <button
            type="button"
            className="btn"
            aria-haspopup="dialog"
            onClick={() => setSettingsOpen(true)}
          >
            Settings
          </button>
        </div>
      </header>

      {isSimulated && (
        <div className="sim-banner" role="status" aria-live="polite">
          <span className="sim-banner-tag">SIMULATED</span>
          <span>{formatSimulatedBannerText(engineState?.selectedSource)}</span>
        </div>
      )}

      {lastError && (
        <div className="error-strip" role="alert">
          <span>{lastError}</span>
          <button
            type="button"
            className="btn btn-xs"
            onClick={() => setLastError(null)}
            aria-label="Dismiss error"
          >
            Dismiss
          </button>
        </div>
      )}

      <main className="grid">
        <SpectrumWaterfall
          sfft={lastSfft}
          connectionState={connState}
          frameCount={frameCount}
          simulated={isSimulated}
          vfoOffsetHz={activeVfo?.offset ?? 0}
          vfoBandwidthHz={activeVfo?.bandwidth ?? engineState?.radio.bandwidth ?? 0}
          onAutoRange={({ minDb, maxDb }) => runRpc((c) => c.setFftRange(minDb, maxDb), false)}
          onFrozenChange={setWaterfallFrozen}
          onTune={handleTune}
        />

        <BookmarksPanel
          connected={isConnected}
          centerFreqHz={centerFreq}
          activeMode={activeMode}
          formOpen={bookmarkFormOpen}
          onFormOpenChange={setBookmarkFormOpen}
          onSelectBookmark={handleSelectBookmark}
        />

        <section className="panel panel-vfo">
          <div className="panel-header">
            <span className="panel-header-title">
              <span>VFO &amp; RF Meter</span>
              {isSimulated && <span className="badge badge-simulated">SIMULATED</span>}
            </span>
            <span className="mono muted">
              {engineState?.selectedSource ?? "no source"}
              {engineState?.rigctl?.listening
                ? ` · rigctl:${engineState.rigctl.port ?? 4532}`
                : ""}
            </span>
          </div>

          <VfoControls
            engineState={engineState}
            connected={isConnected}
            thinStream={thinStream}
            audioEnabled={audio.enabled}
            audioMuted={audio.muted}
            audioVolume={audio.volume}
            stepHz={stepHz}
            seekDirection={seekDirection}
            onSeek={(direction) => void handleSeek(direction)}
            onStepChange={setStepHz}
            onTune={handleTune}
            onSetMode={handleSetMode}
            onSetSquelch={handleSetSquelch}
            onSetGain={handleSetGain}
            onToggleThinStream={handleToggleThinStream}
            onToggleAudio={handleToggleAudio}
            onToggleMute={audio.setMuted}
            onSetVolume={audio.setVolume}
          />

          <SMeter
            smtr={lastSmtr}
            simulated={isSimulated}
            squelchEnabled={engineState?.radio.squelchEnabled}
            squelchLevelDb={engineState?.radio.squelchLevel ?? -60}
          />

          <div className="status-footer mono muted">
            <span>
              TX:{" "}
              {engineState?.tx
                ? `${engineState.tx.backend} (${engineState.tx.armed ? "ARMED" : "SAFE"})`
                : "rx-only"}
            </span>
            <span>
              Audio:{" "}
              {audio.sampleRateHz
                ? `${audio.sampleRateHz} Hz · #${audio.lastSeq ?? 0}${audio.queuedMs !== null ? ` · ${audio.queuedMs} ms` : ""}${audio.underruns > 0 ? ` · ${audio.underruns}x underrun` : ""}`
                : "idle"}
            </span>
          </div>
        </section>

        <div className="right-stack">
          <DecoderPanel
            decoders={engineState?.decoders ?? []}
            events={decoderEvents}
            connected={isConnected}
            simulated={isSimulated}
            onToggleDecoder={handleToggleDecoder}
            onClearEvents={() => setDecoderEvents([])}
          />

          {visuals.adsb && <AdsbRadar tracks={aircraft} simulated={isSimulated} />}

          {/* Stays mounted while hidden so received tiles and capture history survive. */}
          <div className="imagery-slot" hidden={!visuals.meteor}>
            <ProgressiveImagePanel
              tileSink={simgSinkRef}
              connected={isConnected}
              onHistoryChange={handleSimgHistoryChange}
            />
          </div>
        </div>
      </main>

      <SettingsModal open={settingsOpen} onClose={() => setSettingsOpen(false)}>
        <ThemeControl />

        <DiagnosticsBar snapshot={diagnosticsSnapshot} />

        <section className="settings-section" aria-label="Sync">
          <h3>Sync</h3>
          <div className="settings-row">
            <button
              type="button"
              className="btn btn-xs"
              disabled={!isConnected}
              onClick={() => clientRef.current?.requestSync()}
            >
              SYNC
            </button>
            <select
              className="select-mono"
              aria-label="Live SYNC refresh rate"
              value={syncRateHz}
              onChange={(e) => setSyncRateHz(Number(e.target.value) as SyncRateHz)}
            >
              {SYNC_RATE_PRESETS.map((preset) => (
                <option key={preset.rateHz} value={preset.rateHz}>
                  {preset.label}
                </option>
              ))}
            </select>
          </div>
          <p className="muted">Pulls fresh spectrum (FFT) and S-meter frames from the engine.</p>
        </section>

        <section className="settings-section" aria-label="Keyboard shortcuts">
          <h3>Keyboard Shortcuts</h3>
          <ul className="shortcut-list mono muted">
            <li>
              <kbd className="kbd">←</kbd> / <kbd className="kbd">→</kbd> Step ({formatStepLabel(stepHz)})
            </li>
            <li>
              <kbd className="kbd">Shift</kbd> + <kbd className="kbd">←</kbd> / <kbd className="kbd">→</kbd>{" "}
              Seek to next signal
            </li>
            <li>
              <kbd className="kbd">Shift</kbd> + <kbd className="kbd">↑</kbd> / <kbd className="kbd">↓</kbd>{" "}
              10× step (VFO readout focused)
            </li>
            <li>
              <kbd className="kbd">M</kbd> {audio.muted ? "Unmute" : "Mute"}
            </li>
            <li>
              <kbd className="kbd">Esc</kbd> Dismiss / Blur
            </li>
          </ul>
        </section>
      </SettingsModal>
    </div>
  );
}
