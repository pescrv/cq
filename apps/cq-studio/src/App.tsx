import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { CqBridgeClient } from "./bridge/client";
import type {
  BridgeBinaryFrame,
  BridgeRemoteState,
  BridgeRpcEvent,
  ConnectionState,
  DemodMode,
  SCON,
  SFFT,
  SIMG,
  SMTR,
} from "./bridge/types";
import ActivityTabs from "./components/ActivityTabs";
import ActivityView from "./components/ActivityView";
import BookmarksPanel from "./components/BookmarksPanel";
import DiagnosticsBar from "./components/DiagnosticsBar";
import FieldShell, { type FieldTab } from "./components/field/FieldShell";
import Hosted, { useHostNode } from "./components/Hosted";
import DesktopConnectionControl from "./components/DesktopConnectionControl";
import DesktopSourceModal from "./components/DesktopSourceModal";
import { useFieldDefaults } from "./hooks/useFieldDefaults";
import FirstLaunchModal from "./components/FirstLaunchModal";
import CommandPalette from "./components/full/CommandPalette";
import FrequencyDial from "./components/full/FrequencyDial";
import FullDecoders from "./components/full/FullDecoders";
import FullHistory from "./components/full/FullHistory";
import FullMap from "./components/full/FullMap";
import FullRadio from "./components/full/FullRadio";
import FullStatusBar from "./components/full/FullStatusBar";
import InspectorDock from "./components/full/InspectorDock";
import { useStationTune } from "./components/full/useStationTune";
import GamepadControl from "./components/GamepadControl";
import LanguageSelect from "./components/LanguageSelect";
import LevelSwitcher from "./components/LevelSwitcher";
import ProgressiveImagePanel from "./components/ProgressiveImagePanel";
import QthSettings from "./components/QthSettings";
import SettingsModal from "./components/SettingsModal";
import UpdateCheck from "./components/UpdateCheck";
import SMeter from "./components/SMeter";
import SpectrumWaterfall from "./components/SpectrumWaterfall";
import ThemeControl from "./components/ThemeControl";
import VfoControls from "./components/VfoControls";
import { useAudioPlayer } from "./hooks/useAudioPlayer";
import { stationHz, tuneStation as tuneInSpan } from "./lib/fullTune";
import {
  SATELLITE_MODULE,
  VFO_MODULES,
  loadRadio,
  moduleLabel,
  readRadio,
  restoreRadio,
  saveRadio,
  switchActivity,
  tabOf,
  tunerOwnership,
  type RadioSettings,
  type Target,
} from "./lib/activity";
import { formatFreqShortMhz, loadBookmarks, type BookmarkEntry } from "./lib/bookmarks";
import { computeAutoDbRange } from "./lib/autoRange";
import {
  activeDecoderCount as countEnabledDecoders,
  buildPaletteItems,
  resolveFullShortcut,
  type CommandPaletteAction,
  type FullWorkspaceTab,
} from "./lib/fullWorkspace";
import { extractEventRow, mergeHistory } from "./lib/history";
import { parseRetryDelayMs } from "./lib/connectionHealth";
import { tidyError } from "./lib/describe";
import { NO_LOSS, isLosing, trackLoss } from "./lib/drops";
import { dropLegacyQth, stationOf } from "./lib/qth";
import { loadSession, saveSession } from "./lib/session";
import { loadToken, saveToken } from "./lib/token";
import { addFrame, type History } from "./lib/tracks";
import { computeSteppedFrequency, resolveStudioShortcut } from "./lib/keyboard";
import {
  SpectrumAverager,
  findStations,
  nextStation,
  seekGuardHz,
  seekHops,
} from "./lib/seek";
import { spectrumStore } from "./lib/spectrumStore";
import { SYNC_INTERVAL_MS, shouldSendSync } from "./lib/syncLoop";
import { DEFAULT_TUNING_STEP_HZ, formatStepLabel } from "./lib/tuningSteps";
import {
  buildDiagnosticsSnapshot,
  type SimgHistoryDiagnostics,
} from "./lib/sessionDiagnostics";
import { isReplayEngineState, isSimulatedEngineState } from "./lib/simulation";
import {
  getWsEndpointPresets,
  LOCAL_DEFAULT_WS_URL,
  matchWsEndpointPreset,
  resolveDefaultWsUrl,
  validateWsUrl,
} from "./lib/wsUrl";
import { closeFirstLaunch, isFirstLaunch } from "./lib/firstLaunch";
import {
  type DesktopTargetMode,
  type EngineError,
  engineError,
  isDesktop,
  loadDesktopMode,
  loadRemoteUrl,
  prepareRemoteConnection,
  runDesktopStartup,
  saveDesktopMode,
  saveRemoteUrl,
  startEngine,
  stopEngine,
} from "./lib/desktop";
import { getLang, subscribeLang, tr } from "./lib/i18n";
import { getUiLevel, subscribeUiLevel } from "./lib/uiLevel";

/** How long a seek waits for settled spectrum lines on one frequency. */
const SEEK_FRAME_TIMEOUT_MS = 4000;
/** Keeps the tab following the server, including changes made by other clients. */
const STATE_POLL_MS = 2000;
/** A radio setting must last this long to count: another client may be mid-switch. */
const RADIO_SETTLE_MS = 3000;

export default function App() {
  // Every string below follows the language: a change renders the whole tree again.
  useSyncExternalStore(subscribeLang, getLang);
  // All levels share one tree, so switching keeps the connection, audio, decoders and
  // waterfall. Full swaps in its own tuning and spectrum; Field has its own layout.
  const level = useSyncExternalStore(subscribeUiLevel, getUiLevel);
  const field = level === "field";
  // Moved between layouts, not remounted: the waterfall and received pictures stay.
  const spectrumHost = useHostNode();
  const imageryHost = useHostNode();
  const [fieldTab, setFieldTab] = useState<FieldTab>("tune");
  // Asked first: what renders below starts storing its own settings.
  const [firstLaunch, setFirstLaunch] = useState(() => isFirstLaunch(window.localStorage));
  const clientRef = useRef<CqBridgeClient | null>(null);
  const desktop = isDesktop();
  const [desktopMode, setDesktopMode] = useState<DesktopTargetMode>(() =>
    desktop ? loadDesktopMode(window.localStorage) : "local",
  );
  const bootGenRef = useRef(0);
  const [engineStarting, setEngineStarting] = useState(false);
  const [engineProblem, setEngineProblem] = useState<EngineError | null>(null);
  /** Server of the current connection. */
  const urlRef = useRef("");
  const isSimulatedRef = useRef(false);
  const bytesWindowRef = useRef(0);
  const lastSampleMsRef = useRef(0);
  const audio = useAudioPlayer();

  const wsPresets = useMemo(() => getWsEndpointPresets(), []);
  const [wsUrl, setWsUrl] = useState(() => {
    if (desktop && loadDesktopMode(window.localStorage) === "remote") {
      return loadSession(window.localStorage) ?? loadRemoteUrl(window.localStorage) ?? "";
    }
    return resolveDefaultWsUrl();
  });
  const selectedPreset = matchWsEndpointPreset(wsUrl, wsPresets);
  const [token, setToken] = useState("");
  const [connState, setConnState] = useState<ConnectionState>("disconnected");
  const [connDetail, setConnDetail] = useState<string>("");
  const [pingRttMs, setPingRttMs] = useState<number | null>(null);
  const [uptimeMs, setUptimeMs] = useState<number | null>(null);
  const [retryDeadlineMs, setRetryDeadlineMs] = useState<number | null>(null);
  const [retryRemainingMs, setRetryRemainingMs] = useState<number | null>(null);
  const [bytesPerSec, setBytesPerSec] = useState(0);
  const [engineState, setEngineState] = useState<BridgeRemoteState | null>(null);
  const [lastSfft, setLastSfft] = useState<SFFT | null>(null);
  const [lastSmtr, setLastSmtr] = useState<SMTR | null>(null);
  const [lastScon, setLastScon] = useState<SCON | null>(null);
  const [fullTab, setFullTab] = useState<FullWorkspaceTab>("radio");
  const [fullDecoderModule, setFullDecoderModule] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const simgSinkRef = useRef<((tile: SIMG) => void) | null>(null);
  const [history, setHistory] = useState<History>({});
  const [simgHistoryStats, setSimgHistoryStats] = useState<SimgHistoryDiagnostics>({
    count: 0,
    bytes: 0,
  });
  const station = stationOf(engineState);
  // Keyed on the values: maps and polls restart only when the place changes, not on each state.
  const { lat: stationLat, lon: stationLon } = station.qth ?? {};
  const qth = useMemo(
    () => (stationLat === undefined || stationLon === undefined ? null : { lat: stationLat, lon: stationLon }),
    [stationLat, stationLon],
  );
  // After `isFirstLaunch` above, which counts it as a sign of an earlier visit.
  useEffect(() => dropLegacyQth(window.localStorage), []);
  const [nowMs, setNowMs] = useState(() => Date.now());
  /** The activity being switched to; `undefined` when the server is the authority. */
  const [pending, setPending] = useState<string | null | undefined>(undefined);
  const [radio, setRadio] = useState<RadioSettings | null>(null);
  const radioRef = useRef<RadioSettings | null>(null);
  const switchingRef = useRef(false);
  /** A source failure ended an activity, leaving the radio on the decoder's channel. */
  const interruptedRef = useRef(false);
  const resumeAudioRef = useRef(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /** A view on screen without the radio having been asked to receive it. */
  const [browsing, setBrowsing] = useState<string | null>(null);
  /** The activity the server was last seen doing. */
  const lastModuleRef = useRef<string | null>(null);
  const [frameCount, setFrameCount] = useState(0);
  const [thinStream, setThinStream] = useState(false);
  const [waterfallFrozen, setWaterfallFrozen] = useState(false);
  const [spectrumPushActive, setSpectrumPushActive] = useState(false);
  const lastUiSfftRef = useRef<SFFT | null>(null);
  const lastUiSmtrRef = useRef<SMTR | null>(null);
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
      setUptimeMs(null);
      return;
    }

    const startMs = Date.now();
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
      setFrameCount(spectrumStore.getFrameCount());
    }, 1000);

    const uiSnapshotTimer = window.setInterval(() => {
      const nextSfft = spectrumStore.getLatestSfft();
      if (nextSfft !== lastUiSfftRef.current) {
        lastUiSfftRef.current = nextSfft;
        setLastSfft(nextSfft);
      }
      const nextSmtr = spectrumStore.getLatestSmtr();
      if (nextSmtr !== lastUiSmtrRef.current) {
        lastUiSmtrRef.current = nextSmtr;
        setLastSmtr(nextSmtr);
      }
    }, 200);

    const pingTimer = window.setInterval(() => {
      const client = clientRef.current;
      if (!client) return;
      void measurePing(client).catch(() => {
        // Keep last RTT until connection state transitions or next ping succeeds.
      });
    }, 5000);

    return () => {
      window.clearInterval(rateTimer);
      window.clearInterval(uiSnapshotTimer);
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

  /** What the server heard while nobody, or another client, was looking. */
  const loadHistory = async (client: CqBridgeClient) => {
    try {
      const messages = await client.historyMessages();
      if (clientRef.current !== client) return;
      setHistory((prev) => mergeHistory(prev, messages));
      // The picture arrives as ordinary `SIMG` frames.
      await client.historyPicture();
    } catch {
      // A server without a history has nothing to add.
    }
  };

  const connect = (url: string, typedToken: string, remoteDesktop = false) => {
    setSettingsOpen(false);
    setBrowsing(null);
    lastModuleRef.current = null;
    clientRef.current?.disconnect();
    setLastError(null);
    resumeAudioRef.current = false;
    interruptedRef.current = false;

    let validatedUrl: string;
    let accessToken: string;
    if (remoteDesktop) {
      const prepared = prepareRemoteConnection(url, typedToken, () => window.sessionStorage);
      if (!prepared.ok) {
        setConnState("error");
        setConnDetail(prepared.reason === "invalid_token" ? "invalid token" : "invalid URL");
        setLastError(
          prepared.reason === "invalid_token"
            ? tr("desktop.invalidToken")
            : tr("app.invalidUrl", { url }),
        );
        return;
      }
      validatedUrl = prepared.url;
      accessToken = prepared.token;
      setWsUrl(validatedUrl);
      saveDesktopMode(window.localStorage, "remote");
      saveRemoteUrl(window.localStorage, validatedUrl);
      setDesktopMode("remote");
    } else {
      // Another server replaces the remembered one only once it has answered.
      if (loadSession(window.localStorage) !== url.trim()) saveSession(window.localStorage, null);
      const valid = validateWsUrl(url);
      if (!valid) {
        setConnState("error");
        setConnDetail("invalid URL");
        setLastError(tr("app.invalidUrl", { url }));
        return;
      }
      validatedUrl = valid;
      // A token typed now wins over the one remembered for this server in this tab.
      accessToken = typedToken.trim() || loadToken(() => window.sessionStorage, validatedUrl);
    }

    // Another server replaces the remembered one only once it has answered.
    if (loadSession(window.localStorage) !== validatedUrl) saveSession(window.localStorage, null);

    radioRef.current = loadRadio(window.localStorage, validatedUrl);
    setRadio(radioRef.current);
    urlRef.current = validatedUrl;

    const client = new CqBridgeClient(
      {
        onConnectionState: (state, detail) => {
          if (clientRef.current !== client) return;
          setConnState(state);
          setConnDetail(detail ?? "");
          if (state === "connected") {
            saveSession(window.localStorage, validatedUrl);
            saveToken(() => window.sessionStorage, validatedUrl, accessToken);
            setToken("");
            setLastError(null);
            void (async () => {
              try {
                await measurePing(client);
                if (clientRef.current !== client) return;
                await refreshState(client);
                await loadHistory(client);
              } catch (err) {
                if (clientRef.current !== client) return;
                setLastError(err instanceof Error ? err.message : String(err));
              }
            })();
          }
          if (state === "disconnected") {
            bytesWindowRef.current = 0;
            spectrumStore.reset();
            lastUiSfftRef.current = null;
            lastUiSmtrRef.current = null;
            setBytesPerSec(0);
            setPingRttMs(null);
            setEngineState(null);
            setLastSfft(null);
            setLastSmtr(null);
            setLastScon(null);
            setFrameCount(0);
            setSpectrumPushActive(false);
            audio.reset();
          }
        },
        onBinaryBytes: (byteLength: number) => {
          if (clientRef.current !== client) return;
          bytesWindowRef.current += byteLength;
        },
        onFrame: (frame: BridgeBinaryFrame) => {
          if (clientRef.current !== client) return;
          spectrumStore.incrementFrameCount();
          switch (frame.magic) {
            case "SFFT":
              spectrumStore.pushSfft(frame);
              averagerRef.current.push(frame);
              if (lastUiSfftRef.current === null) {
                lastUiSfftRef.current = frame;
                setLastSfft(frame);
              }
              break;
            case "SMTR":
              spectrumStore.pushSmtr(frame);
              if (lastUiSmtrRef.current === null) {
                lastUiSmtrRef.current = frame;
                setLastSmtr(frame);
              }
              break;
            case "SCON":
              setLastScon(frame);
              break;
            case "SAUD":
              audio.pushFrame(frame);
              break;
            case "SIMG":
              simgSinkRef.current?.(frame);
              break;
          }
        },
        onEvent: (ev: BridgeRpcEvent) => {
          if (clientRef.current !== client) return;
          const data = (ev.data ?? {}) as Record<string, unknown>;
          // The server disabled a decoder on its own (retune, stop, source error).
          if (ev.event === "decoder.status") {
            if (String(data.reason).startsWith("source")) interruptedRef.current = true;
            if (typeof data.message === "string") {
              setLastError(
                typeof data.decoder === "string" && typeof data.reason === "string"
                  ? tr("app.stoppedBy", { name: moduleLabel(data.decoder), reason: data.reason })
                  : data.message,
              );
            }
            void refreshState(client);
          }
          // Somebody started or ended a sweep: the tuning on screen is out of date.
          if (ev.event === "sweep.changed") void refreshState(client);
          // The server reconnected its receiver and put tuning and decoders back itself:
          // restoring from here too would move them again.
          if (ev.event === "source.recovered") {
            interruptedRef.current = false;
            setLastError(null);
            void refreshState(client);
          }
          if (ev.event === "decoder.frame" && typeof data.decoder === "string") {
            const module = data.decoder;
            const row = extractEventRow(ev);
            setHistory((prev) => addFrame(prev, module, row, data.payload));
          }
        },
        onError: (err) => {
          if (clientRef.current !== client) return;
          setLastError(err.message);
        },
      },
      { url: validatedUrl, token: accessToken },
    );

    clientRef.current = client;
    client.connect();
  };

  const handleConnect = () => connect(wsUrl, token, desktop && desktopMode === "remote");

  const connectRemote = (url: string, typedToken: string) => {
    bootGenRef.current += 1;
    setEngineProblem(null);
    setEngineStarting(false);
    if (desktop) {
      void stopEngine().catch(() => {});
    }
    connect(url, typedToken, true);
  };

  /** Desktop app: have the host start (or find) `cq-sentinel`, then connect to it. */
  const bootEngine = async (device: string | null, restart: boolean) => {
    const gen = ++bootGenRef.current;
    saveDesktopMode(window.localStorage, "local");
    setDesktopMode("local");
    setSettingsOpen(false);
    setEngineProblem(null);
    setEngineStarting(true);
    if (restart || clientRef.current) {
      clientRef.current?.disconnect();
      clientRef.current = null;
    }
    try {
      const url = await startEngine(device, restart);
      if (bootGenRef.current !== gen) {
        void stopEngine().catch(() => {});
        return;
      }
      setWsUrl(url);
      connect(url, "", false);
    } catch (err) {
      if (bootGenRef.current !== gen) return;
      setEngineProblem(engineError(err));
    } finally {
      if (bootGenRef.current === gen) {
        setEngineStarting(false);
      }
    }
  };

  /** Switch between the bundled local sidecar and a remote `cq-sentinel` server. */
  const switchDesktopMode = (nextMode: DesktopTargetMode, options?: { autoStartLocal?: boolean }) => {
    if (nextMode === desktopMode && !options?.autoStartLocal) return;
    const wasActive =
      (connState !== "disconnected" && connState !== "error") || engineStarting;
    bootGenRef.current += 1;
    saveDesktopMode(window.localStorage, nextMode);
    setDesktopMode(nextMode);
    setEngineProblem(null);
    setLastError(null);

    if (nextMode === "remote") {
      setEngineStarting(false);
      if (clientRef.current) {
        saveSession(window.localStorage, null);
        clientRef.current.disconnect();
        clientRef.current = null;
        audio.setEnabled(false);
      }
      void stopEngine().catch(() => {});
      const savedRemote = loadRemoteUrl(window.localStorage);
      setWsUrl((current) => {
        const trimmed = current.trim();
        if (!trimmed || trimmed === LOCAL_DEFAULT_WS_URL || /^ws:\/\/127\.0\.0\.1:\d+/.test(trimmed)) {
          return savedRemote ?? "";
        }
        return current;
      });
      return;
    }

    if (clientRef.current) {
      saveSession(window.localStorage, null);
      clientRef.current.disconnect();
      clientRef.current = null;
      audio.setEnabled(false);
    }
    setToken("");
    setWsUrl(LOCAL_DEFAULT_WS_URL);
    if (options?.autoStartLocal || wasActive) {
      void bootEngine(null, false);
    }
  };

  // A reload takes up the connection it had. Connecting only reads the radio's state.
  useEffect(() => {
    if (desktop) {
      runDesktopStartup({
        storage: window.localStorage,
        startLocal: () => void bootEngine(null, false),
        setUrl: setWsUrl,
        connectRemote: (url) => connect(url, "", true),
      });
      return;
    }
    const url = loadSession(window.localStorage);
    if (url === null) return;
    setWsUrl(url);
    connect(url, "");
    // Once per page load.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleDisconnect = () => {
    saveSession(window.localStorage, null);
    clientRef.current?.disconnect();
    clientRef.current = null;
    setSettingsOpen(false);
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

  const remember = useCallback((next: RadioSettings) => {
    radioRef.current = next;
    setRadio(next);
    saveRadio(window.localStorage, urlRef.current, next);
  }, []);

  /** Make the radio do `target`, or be a radio again. */
  const selectActivity = async (target: Target | null) => {
    const client = clientRef.current;
    if (!client || switchingRef.current) return;
    switchingRef.current = true;
    seekCancelRef.current?.();
    setLastError(null);
    setPending(target?.module ?? null);
    try {
      await switchActivity(client, target, radioRef.current, remember);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    } finally {
      await refreshState(client);
      switchingRef.current = false;
      setPending(undefined);
    }
  };

  const recovering = Boolean(engineState?.live?.sourceRecovery) && !engineState?.running;

  const handleStartSource = () =>
    runRpc(async (c) => {
      // A start that cuts a reconnection short is restored by the server.
      const restoredByServer = Boolean((await c.getState()).live?.sourceRecovery);
      await c.startSource();
      const saved = radioRef.current;
      if (!restoredByServer && interruptedRef.current && saved) await restoreRadio(c, saved);
      interruptedRef.current = false;
    });
  const handleStopSource = async () => {
    // What was received stays on screen.
    setBrowsing(view);
    // Stopping ends the activity: leave the radio as it was, not on the decoder's channel.
    if (module !== null) await selectActivity(null);
    runRpc((c) => c.stopSource());
  };

  const full = level === "full";
  const stationTune = useStationTune(clientRef, refreshState, setLastError);

  // Every level shows and tunes the frequency being heard (the VFO, not the capture centre).
  const activeVfoOffset = engineState?.vfos.find((v) => v.name === engineState.selectedVfo)?.offset ?? 0;
  const handleTune = useCallback(
    (freqHz: number) => {
      seekCancelRef.current?.();
      if (full) stationTune.tune(freqHz);
      else runRpc((c) => c.tune(freqHz - activeVfoOffset, engineState?.selectedVfo));
    },
    [full, stationTune.tune, runRpc, activeVfoOffset, engineState?.selectedVfo],
  );

  const handlePanCenter = useCallback(
    (centerHz: number) => {
      seekCancelRef.current?.();
      stationTune.tuneCenter(centerHz, activeVfoOffset);
    },
    [stationTune.tuneCenter, activeVfoOffset],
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
      void (full ? tuneInSpan(client, entry.freqHz) : client.tune(entry.freqHz - activeVfoOffset, engineState?.selectedVfo))
        .then(() => client.setRadioMode(entry.mode, engineState?.radio.instance))
        .then(() => refreshState(client))
        .catch((err) => setLastError(err instanceof Error ? err.message : String(err)));
    },
    [full, activeVfoOffset, engineState?.selectedVfo, engineState?.radio.instance, refreshState],
  );

  const handleSetSquelch = (enabled: boolean, levelDb: number) => {
    runRpc((c) => c.setSquelch(enabled, levelDb, engineState?.radio.instance));
  };

  const handleSetGain = (key: string, gainDb: number) => {
    runRpc((c) => c.setSourceParam(key, gainDb, engineState?.selectedSource));
  };

  const { setFieldThin } = useFieldDefaults({
    field,
    connected: connState === "connected",
    clientRef,
    urlRef,
    onThin: setThinStream,
    onError: setLastError,
  });

  const handleToggleThinStream = (enabled: boolean) => {
    if (field) return setFieldThin(enabled);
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

  const isConnected = connState === "connected";
  const isSourceRunning = Boolean(engineState?.running);
  const isSimulated = isSimulatedEngineState(engineState);
  isSimulatedRef.current = isSimulated;
  const isReplay = isReplayEngineState(engineState);

  const spectrumPushSupported = Boolean(engineState?.live?.spectrumPushSupported);

  useEffect(() => {
    const client = clientRef.current;
    if (!isConnected || !client || !spectrumPushSupported) {
      setSpectrumPushActive(false);
      return;
    }
    const wantPush = isSourceRunning && !waterfallFrozen;
    let cancelled = false;
    void client
      .configureFrontend({ spectrumPush: wantPush })
      .then(() => {
        if (!cancelled && clientRef.current === client) {
          setSpectrumPushActive(wantPush);
        }
      })
      .catch(() => {
        if (!cancelled && clientRef.current === client) {
          setSpectrumPushActive(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [isConnected, spectrumPushSupported, isSourceRunning, waterfallFrozen]);

  useEffect(() => {
    if (
      !shouldSendSync({
        connected: isConnected,
        running: isSourceRunning,
        frozen: waterfallFrozen,
        serverPushActive: spectrumPushActive,
      })
    ) {
      return;
    }

    const timer = window.setInterval(() => {
      const client = clientRef.current;
      if (!client) return;
      client.sendSync();
    }, SYNC_INTERVAL_MS);

    return () => window.clearInterval(timer);
  }, [isConnected, isSourceRunning, waterfallFrozen, spectrumPushActive]);

  useEffect(() => {
    if (!isConnected) return;
    const timer = window.setInterval(() => {
      if (clientRef.current) void refreshState(clientRef.current);
    }, STATE_POLL_MS);
    return () => window.clearInterval(timer);
  }, [isConnected, refreshState]);

  const decoders = engineState?.decoders ?? [];
  const tuner = tunerOwnership(engineState, { connected: isConnected, level, pending, browsing });
  const { module, view } = tuner;
  const inRadio = module === null;

  // Once the server is doing what is being looked at, the view is the activity's own.
  const runningModule = pending === undefined ? module : null;
  useEffect(() => {
    if (runningModule === null) return;
    setBrowsing((b) =>
      b === runningModule || (b === SATELLITE_MODULE && tabOf(runningModule) === "satellite") ? null : b,
    );
  }, [runningModule]);

  // A source that stops takes the activity with it, not what it received.
  const sourceStopped = engineState !== null && !engineState.running;
  useLayoutEffect(() => {
    if (!isConnected || pending !== undefined) return;
    const last = lastModuleRef.current;
    if (module === null && last !== null && sourceStopped) setBrowsing(last);
    lastModuleRef.current = module;
  }, [isConnected, pending, module, sourceStopped]);

  /** With the source stopped, what was heard can be read but not received. */
  const heardModules = useMemo(
    () => new Set(isSourceRunning ? [] : Object.keys(history)),
    [isSourceRunning, history],
  );

  /** A tab was picked. Looking is free: only an activity that is not running reaches the radio. */
  const openTab = (target: string | null) => {
    if (target !== null && tabOf(target) === "satellite" && tabOf(module) === "satellite") return setBrowsing(null);
    if (target !== null && (target === SATELLITE_MODULE || heardModules.has(target))) return setBrowsing(target);
    setBrowsing(null);
    if (target !== module) void selectActivity(target === null ? null : { module: target });
  };

  // What the radio is doing while it is a radio is what "back to" returns to.
  const settled =
    isConnected && isSourceRunning && tuner.owner === "radio" && pending === undefined && engineState
      ? JSON.stringify(readRadio(engineState))
      : null;
  useEffect(() => {
    if (settled === null) return;
    const timer = window.setTimeout(() => remember(JSON.parse(settled) as RadioSettings), RADIO_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [settled, remember]);

  const clocked = view !== null || field || (full && (fullTab === "decoders" || fullTab === "map"));
  useEffect(() => {
    if (!clocked) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    setNowMs(Date.now());
    return () => window.clearInterval(timer);
  }, [clocked]);

  // Audio belongs to Radio: silent elsewhere, back on return.
  useEffect(() => {
    if (!isConnected) return;
    if (!inRadio && audio.enabled) {
      resumeAudioRef.current = true;
      handleToggleAudio(false);
    } else if (inRadio && resumeAudioRef.current) {
      resumeAudioRef.current = false;
      handleToggleAudio(true);
    }
    // Only a change of activity may toggle it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inRadio, isConnected]);

  // Lost data: each snapshot is compared with the one before.
  const lossRef = useRef(NO_LOSS);
  const [losing, setLosing] = useState({ any: false, dsp: false });
  useEffect(() => {
    const now = Date.now();
    lossRef.current = engineState ? trackLoss(lossRef.current, engineState.live, now) : NO_LOSS;
    const any = isLosing(lossRef.current.lossAt, now);
    const dsp = isLosing(lossRef.current.dspAt, now);
    setLosing((prev) => (prev.any === any && prev.dsp === dsp ? prev : { any, dsp }));
  }, [engineState]);

  const backLabel = radio ? `← ${formatFreqShortMhz(radio.stationHz)} MHz` : `← ${tr("tab.radio")}`;
  const decodable = VFO_MODULES.filter((m) => decoders.some((d) => d.module === m));

  const activeVfo = engineState?.vfos.find((v) => v.name === engineState.selectedVfo);
  const centerFreq = engineState?.centerFreq;
  // Every level displays the frequency being heard (the selected VFO).
  const dialHz = engineState
    ? full
      ? (stationTune.pendingHz ?? stationHz(engineState))
      : stationHz(engineState)
    : undefined;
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
        replay: isReplay,
        activeDecoderCount,
        totalDecoderCount,
        decoderEventCount: Object.values(history).reduce((n, h) => n + h.events.length, 0),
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
      history,
      engineState,
      frameCount,
      isReplay,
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
    const guardHz = seekGuardHz(
      mode,
      activeVfo?.bandwidth ?? engineState.radio.bandwidth ?? 0,
      centerFreq + offsetHz,
    );
    const startHz = centerFreq;
    let moved = false;
    try {
      const here = await averageAt(null);
      if (!here) {
        if (!cancelled) setLastError(tr("seek.noSpectrum"));
        return;
      }
      let target = nextStation(findStations(here, mode), startHz + offsetHz, direction, guardHz);
      const hops = seekHops(startHz, here.sampleRateHz, direction);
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
        setLastError(tr("seek.notFound"));
      }
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    } finally {
      seekCancelRef.current = null;
      setSeekDirection(null);
      if (clientRef.current === client) await refreshState(client);
    }
  };

  /** Field talks in station frequencies: the centre sits the VFO offset below. */
  const tuneStation = async (stationHz: number, mode?: DemodMode) => {
    const client = clientRef.current;
    if (!client) return;
    seekCancelRef.current?.();
    setLastError(null);
    try {
      await client.tune(stationHz - (activeVfo?.offset ?? 0), engineState?.selectedVfo);
      if (mode) await client.setRadioMode(mode, engineState?.radio.instance);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
    await refreshState(client);
  };

  const toggleDecoder = (module: string) => {
    const decoder = decoders.find((d) => d.module === module);
    if (!isSourceRunning) return setBrowsing(module);
    if (decoder?.enabled) return void selectActivity(null);
    if (decoder?.unavailable) return setLastError(`${moduleLabel(module)}: ${decoder.unavailable}`);
    setBrowsing(null);
    void selectActivity({ module });
  };

  /** A request whose end is waited for, so the next one can follow it. */
  const sendRpc = async (action: (client: CqBridgeClient) => Promise<unknown>) => {
    const client = clientRef.current;
    if (!client) return;
    try {
      await action(client);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
    await refreshState(client);
  };

  const handlePaletteAction = useCallback(
    (action: CommandPaletteAction) => {
      switch (action.type) {
        case "tune":
          setFullTab("radio");
          handleTune(action.freqHz);
          break;
        case "workspace":
          setFullTab(action.tab);
          break;
        case "bookmark":
          setFullTab("radio");
          handleSelectBookmark(action.entry);
          break;
        case "decoder":
          setFullDecoderModule(action.module);
          setFullTab("decoders");
          break;
        case "mode":
          handleSetMode(action.mode);
          break;
        case "toggle_source":
          if (engineState?.running || recovering) void handleStopSource();
          else handleStartSource();
          break;
        case "toggle_mute":
          audio.setMuted(!audio.muted);
          break;
        case "toggle_freeze": {
          const btns = document.querySelectorAll<HTMLButtonElement>(".full-spectrum .spectrum-toolbar button");
          for (const b of btns) {
            if (b.textContent === tr("spectrum.freeze") || b.textContent === tr("spectrum.resume")) {
              b.click();
              break;
            }
          }
          break;
        }
        case "auto_db": {
          const btns = document.querySelectorAll<HTMLButtonElement>(".full-spectrum .spectrum-toolbar button");
          let clicked = false;
          for (const b of btns) {
            if (b.textContent === tr("spectrum.autoDb")) {
              b.click();
              clicked = true;
              break;
            }
          }
          if (!clicked) {
            const latest = spectrumStore.getLatestSfft() ?? lastSfft;
            if (latest) {
              const next = computeAutoDbRange(latest.bins);
              if (next) runRpc((c) => c.setFftRange(next.minDb, next.maxDb), false);
            }
          }
          break;
        }
        case "toggle_sigmf":
          runRpc((c) => (engineState?.sigmf?.active ? c.sigmfStop() : c.sigmfStart()));
          break;
        case "add_bookmark":
          setFullTab("radio");
          setBookmarkFormOpen(true);
          break;
        case "open_settings":
          setSettingsOpen(true);
          break;
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [audio, engineState?.running, engineState?.sigmf?.active, handleSelectBookmark, handleSetMode, handleTune, lastSfft, recovering, runRpc],
  );

  const paletteItems = useMemo(() => {
    if (!full) return [];
    let bookmarks: BookmarkEntry[] = [];
    try {
      bookmarks = loadBookmarks(window.localStorage);
    } catch {
      bookmarks = [];
    }
    return buildPaletteItems({
      bookmarks,
      decoders,
      running: Boolean(engineState?.running),
      muted: audio.muted,
      frozen: waterfallFrozen,
      sigmfActive: Boolean(engineState?.sigmf?.active),
    });
  }, [audio.muted, decoders, engineState?.running, engineState?.sigmf?.active, full, paletteOpen, waterfallFrozen]);

  useEffect(() => {
    const onKeyDown = (ev: globalThis.KeyboardEvent) => {
      // A modal owns the keyboard (and its native Escape) while open.
      if (settingsOpen || firstLaunch) return;

      if (full) {
        const fullAction = resolveFullShortcut(ev, {
          modalOpen: settingsOpen || firstLaunch,
          paletteOpen,
        });
        if (fullAction) {
          ev.preventDefault();
          if (fullAction.type === "palette") {
            setPaletteOpen((v) => !v);
          } else if (fullAction.type === "workspace") {
            setFullTab(fullAction.tab);
          } else if (fullAction.type === "mode") {
            if (isConnected) handleSetMode(fullAction.mode);
          } else if (fullAction.type === "bookmark") {
            handlePaletteAction({ type: "add_bookmark" });
          } else if (fullAction.type === "freeze") {
            handlePaletteAction({ type: "toggle_freeze" });
          } else if (fullAction.type === "auto_db") {
            handlePaletteAction({ type: "auto_db" });
          } else if (fullAction.type === "sigmf_toggle") {
            if (isConnected) handlePaletteAction({ type: "toggle_sigmf" });
          } else if (fullAction.type === "focus_freq") {
            const dial = document.querySelector<HTMLElement>(".dial-digit");
            if (dial) dial.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
          } else if (fullAction.type === "toggle_source") {
            if (isConnected) handlePaletteAction({ type: "toggle_source" });
          }
          return;
        }
      }

      if (paletteOpen) return;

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

      // Tuning belongs to Radio. A focused control may already have handled the arrow.
      if ((full ? fullTab !== "radio" : view !== null || !inRadio) || ev.defaultPrevented) return;

      if (action.type === "seek") {
        if (!isConnected || centerFreq === undefined) return;
        ev.preventDefault();
        void handleSeek(action.direction);
        return;
      }

      if (action.type === "step_freq") {
        if (!isConnected || centerFreq === undefined) return;
        const next = computeSteppedFrequency(dialHz ?? centerFreq, action.direction, stepHz, false);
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
    dialHz,
    engineState,
    full,
    fullTab,
    handlePaletteAction,
    handleSetMode,
    handleTune,
    inRadio,
    isConnected,
    lastError,
    paletteOpen,
    stepHz,
    view,
    firstLaunch,
  ]);

  const offline = connState === "disconnected" || connState === "error";
  const waiting = connState === "connecting" || connState === "reconnecting";
  const retryLabel =
    retryDeadlineMs !== null && retryRemainingMs !== null
      ? tr("app.retrying", { s: Math.ceil(retryRemainingMs / 1000) })
      : tr("app.connecting");

  const connectionForm = (label: string, options?: { compact?: boolean; inSettings?: boolean }) =>
    desktop ? (
      <DesktopConnectionControl
        mode={desktopMode}
        onModeChange={(next) => switchDesktopMode(next)}
        wsUrl={wsUrl}
        onWsUrlChange={setWsUrl}
        token={token}
        onTokenChange={setToken}
        offline={offline}
        engineStarting={engineStarting}
        urlLabel={label}
        compact={options?.compact}
        inSettings={options?.inSettings}
        onStartLocal={() => void bootEngine(null, true)}
        onConnectRemote={() => connectRemote(wsUrl, token)}
      />
    ) : (
      <form
        className="conn-form"
        onSubmit={(e) => {
          e.preventDefault();
          handleConnect();
        }}
      >
        <input
          className="url-input"
          type="text"
          value={wsUrl}
          onChange={(e) => setWsUrl(e.target.value)}
          aria-label={label}
          spellCheck={false}
          disabled={!offline}
        />
        {offline && (
          <input
            className="url-input token-input"
            type="password"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder="Token"
            aria-label={tr("app.accessToken")}
            autoComplete="off"
          />
        )}
        {offline && (
          <button type="submit" className="btn btn-primary">
            {tr("app.connect")}
          </button>
        )}
      </form>
    );

  const errorStrip = lastError && (
        <div className="error-strip" role="alert">
          <span>{tidyError(lastError)}</span>
          <button
            type="button"
            className="btn btn-xs"
            onClick={() => setLastError(null)}
            aria-label={tr("app.dismissError")}
          >
            {tr("app.dismiss")}
          </button>
        </div>
        );

  const offlineCard = (
    <div className="offline-box">
      <div className="offline-box-head">
        <strong className="mono">{tr("app.notConnected")}</strong>
        <span className="pill-offline">{tr("simple.offline")}</span>
      </div>
      {connectionForm(tr("app.wsUrl"))}
    </div>
  );

  const spectrum = (
    full ? (
      <FullRadio
        sfft={inRadio && isSourceRunning ? lastSfft : null}
        store={spectrumStore}
        stopped={isConnected && !isSourceRunning}
        connectionState={connState}
        frameCount={frameCount}
        simulated={isSimulated}
        replay={isReplay}
        vfos={engineState?.vfos ?? []}
        selectedVfo={engineState?.selectedVfo ?? ""}
        mode={activeMode}
        annotations={engineState?.sigmfAnnotations ?? []}
        stationHz={dialHz}
        onBand={(freqHz, mode) =>
          mode ? handleSelectBookmark({ freqHz, mode } as BookmarkEntry) : handleTune(freqHz)
        }
        onAutoRange={({ minDb, maxDb }) => runRpc((c) => c.setFftRange(minDb, maxDb), false)}
        onFrozenChange={setWaterfallFrozen}
        onTune={handleTune}
        onPanCenter={handlePanCenter}
        onVfoOffset={(vfo, offsetHz) => stationTune.moveVfo({ vfo, offsetHz })}
        onVfoSelect={(vfo) => runRpc((c) => c.vfoSelect(vfo))}
      />
    ) : (
      <SpectrumWaterfall
        // Field shows what the receiver is on, also while a decoder has it.
        sfft={(inRadio || field) && isSourceRunning ? lastSfft : null}
        store={spectrumStore}
        stopped={isConnected && !isSourceRunning}
        onStart={!field && isConnected && !isSourceRunning && !recovering ? handleStartSource : undefined}
        offlineContent={!field && offline ? offlineCard : undefined}
        connectionState={connState}
        frameCount={frameCount}
        simulated={isSimulated}
        replay={isReplay}
        vfoOffsetHz={activeVfo?.offset ?? 0}
        vfoBandwidthHz={activeVfo?.bandwidth ?? engineState?.radio.bandwidth ?? 0}
        onAutoRange={({ minDb, maxDb }) => runRpc((c) => c.setFftRange(minDb, maxDb), false)}
        onFrozenChange={setWaterfallFrozen}
        onTune={(hz) => {
          if (!field) handleTune(hz);
          else if (!tuner.locked) void tuneStation(hz);
        }}
        onPan={
          !tuner.locked && centerFreq !== undefined
            ? (deltaHz) => {
                if (field) void tuneStation(Math.round(centerFreq + (activeVfo?.offset ?? 0) + deltaHz));
                else handlePanCenter(Math.round(centerFreq + deltaHz));
              }
            : undefined
        }
      />
    )
  );

  return (
    <div
      className={`shell${isSimulated ? " shell-simulated" : ""}${field ? " field" : ""}${!field && !full && offline ? " shell-offline" : ""}`}
      data-ui-level={level}
    >
      {createPortal(spectrum, spectrumHost)}
      {createPortal(
        <ProgressiveImagePanel tileSink={simgSinkRef} connected={isConnected} onHistoryChange={handleSimgHistoryChange} />,
        imageryHost,
      )}
      {!field && (
      <header className="topbar">
        <div className="brand">
          <img className="brand-mark" src="./cq-mark.svg" alt="CQ" width={28} height={28} />
          {isSimulated && (
            <span className="badge badge-simulated" role="status" title={tr("app.simulatedTitle")}>
              {tr("app.simulated")}
            </span>
          )}
          {isConnected && isReplay && (
            <span className="badge badge-simulated" role="status">
              {tr("app.recording")}
            </span>
          )}
          {isConnected && recovering && (
            <span className="badge badge-loss" role="status">
              {tr("conn.reconnecting")}
            </span>
          )}
          {tuner.owner === "sweep" && (
            <span className="badge badge-loss" role="status" title={tr("app.sweepingTitle")}>
              {tr("app.sweeping")}
            </span>
          )}
          {isConnected && (engineState?.recorder?.active || engineState?.sigmf?.active) && (
            <span className="badge badge-loss" role="status">
              {engineState.sigmf?.active ? "REC IQ" : "REC"}
            </span>
          )}
          {view === null && !offline && losing.dsp && (
            <span className="badge badge-loss" role="status">
              {tr("view.dropping")}
            </span>
          )}
        </div>

        {full && isConnected && dialHz !== undefined && (
          <FrequencyDial
            hz={dialHz}
            locked={tuner.owner === "sweep"}
            onTune={handleTune}
          />
        )}

        {!offline && !full && (
          <ActivityTabs
            module={view}
            running={module}
            decoders={decoders}
            viewable={heardModules}
            ready={isConnected && isSourceRunning && pending === undefined}
            onSelect={openTab}
            onRefused={setLastError}
          />
        )}

        {!offline && full && (
          <nav className="full-ws-tabs" role="tablist" aria-label="Workspace">
            <button
              type="button"
              role="tab"
              className="full-ws-tab"
              aria-selected={fullTab === "radio"}
              onClick={() => setFullTab("radio")}
            >
              Radio
            </button>
            <button
              type="button"
              role="tab"
              className="full-ws-tab"
              aria-selected={fullTab === "decoders"}
              onClick={() => setFullTab("decoders")}
            >
              <span>Decoders</span>
              {countEnabledDecoders(decoders) > 0 && (
                <>
                  <span className="full-ws-dot" />
                  <span className="mono">{countEnabledDecoders(decoders)}</span>
                </>
              )}
            </button>
            <button
              type="button"
              role="tab"
              className="full-ws-tab"
              aria-selected={fullTab === "map"}
              onClick={() => setFullTab("map")}
            >
              Map
            </button>
            <button
              type="button"
              role="tab"
              className="full-ws-tab"
              aria-selected={fullTab === "history"}
              onClick={() => setFullTab("history")}
            >
              History
            </button>
          </nav>
        )}

        <div className="conn-controls">
          {offline && full && connectionForm(tr("app.wsUrl"), { compact: true })}
          {waiting && (
            <>
              <span className="conn-wait mono" role="status">
                {retryLabel}
              </span>
              <button type="button" className="btn" onClick={handleDisconnect}>
                {tr("app.cancel")}
              </button>
            </>
          )}
          {isConnected && (
            <>
              <span className="conn-dot" role="status" aria-label={tr("app.connected")} title={tr("app.connectedTo", { url: urlRef.current })} />
              {engineState?.running || recovering ? (
                <button type="button" className="btn" onClick={() => void handleStopSource()}>
                  {tr("app.stopRadio")}
                </button>
              ) : (
                <button type="button" className="btn btn-primary" onClick={handleStartSource}>
                  {tr("app.startRadio")}
                </button>
              )}
            </>
          )}
          {full && (
            <button
              type="button"
              className="full-cmdk-btn"
              title="Command Palette (Ctrl/Cmd+K)"
              aria-label="Command Palette"
              onClick={() => setPaletteOpen(true)}
            >
              ⌘K
            </button>
          )}
          <LevelSwitcher />
          <button
            type="button"
            className="btn"
            aria-haspopup="dialog"
            aria-label={tr("settings.title")}
            title={tr("settings.title")}
            onClick={() => setSettingsOpen(true)}
          >
            ⚙
          </button>
        </div>
      </header>
      )}

      {!field && !full && isConnected && tuner.locked && (
        <div className="ownership-strip" role="status">
          <div className="ownership-strip-info">
            {tuner.owner === "sweep" ? (
              <>
                <span className="pill-lock">{tr("app.sweeping")}</span>
                {dialHz !== undefined && <span className="mono">{formatFreqShortMhz(dialHz)} MHz</span>}
              </>
            ) : (
              tuner.module && (
                <>
                  <span className="pill-lock">
                    {tr("simple.lockedBy", { name: moduleLabel(tuner.module) })}
                  </span>
                  <span className="mono">
                    {(() => {
                      const d = decoders.find((item) => item.module === tuner.module);
                      const f = d?.frequencies?.[0] ?? d?.defaultFrequency ?? dialHz;
                      return f !== undefined ? `${formatFreqShortMhz(f)} MHz` : "—";
                    })()}
                    {resumeAudioRef.current ? ` · ${tr("simple.audioPaused")}` : ""}
                  </span>
                </>
              )
            )}
          </div>
          <button
            type="button"
            className="btn btn-xs btn-primary"
            disabled={pending !== undefined}
            onClick={() =>
              tuner.owner === "sweep" ? runRpc((c) => c.stopSweep()) : void selectActivity(null)
            }
          >
            {tuner.owner === "sweep"
              ? radio
                ? tr("simple.stopSweepTo", { freq: formatFreqShortMhz(radio.stationHz) })
                : tr("simple.stopSweep")
              : radio
                ? tr("simple.returnTo", { freq: formatFreqShortMhz(radio.stationHz) })
                : tr("simple.returnRadio")}
          </button>
        </div>
      )}

      {!field && errorStrip}

      {!field && (
      <main className="grid" hidden={full ? fullTab !== "radio" || offline : view !== null}>
        <Hosted node={spectrumHost} />

        {full ? (
          <InspectorDock
            client={clientRef.current}
            connected={isConnected}
            engineState={engineState}
            dialHz={dialHz}
            smtr={isSourceRunning ? lastSmtr : null}
            running={isSourceRunning}
            audioEnabled={audio.enabled}
            audioMuted={audio.muted}
            audioVolume={audio.volume}
            stepHz={stepHz}
            seekDirection={seekDirection}
            onStepChange={setStepHz}
            onSeek={(direction) => void handleSeek(direction)}
            onTune={handleTune}
            onSetMode={handleSetMode}
            onSetSquelch={handleSetSquelch}
            onSetGain={handleSetGain}
            onToggleAudio={handleToggleAudio}
            onToggleMute={audio.setMuted}
            onSetVolume={audio.setVolume}
            onSelectBookmark={handleSelectBookmark}
            onRefreshState={async () => {
              if (clientRef.current) await refreshState(clientRef.current);
            }}
            onError={setLastError}
            sfftBinCount={lastSfft?.binCount}
          />
        ) : (
          <>
            <section className="panel panel-vfo" aria-label={tr("app.receiver")}>
              <SMeter
                smtr={isSourceRunning ? lastSmtr : null}
                squelchEnabled={engineState?.radio.squelchEnabled}
                squelchLevelDb={engineState?.radio.squelchLevel ?? -60}
              />
              <VfoControls
                engineState={engineState && dialHz !== undefined ? { ...engineState, centerFreq: dialHz } : engineState}
                connected={isConnected}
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
                onSetAgc={(on) => runRpc((c) => c.setSourceParam("agc", on, engineState?.selectedSource))}
                onToggleAudio={handleToggleAudio}
                onToggleMute={audio.setMuted}
                onSetVolume={audio.setVolume}
              />
            </section>

            <div className="side-stack">
              <BookmarksPanel
                connected={isConnected}
                centerFreqHz={dialHz}
                activeMode={activeMode}
                formOpen={bookmarkFormOpen}
                onFormOpenChange={setBookmarkFormOpen}
                onSelectBookmark={handleSelectBookmark}
              />
              {decodable.length > 0 && (
                <div className="decode-row" role="group" aria-label={tr("app.decodeGroup")}>
                  <span className="decode-label">{tr("app.decodeHere")}</span>
                  {decodable.map((m) => (
                    <button
                      key={m}
                      type="button"
                      className="btn"
                      disabled={!isSourceRunning || pending !== undefined}
                      onClick={() => void selectActivity({ module: m, onVfo: true })}
                    >
                      {moduleLabel(m)}
                    </button>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </main>
      )}

      {full && !offline && (
        <FullStatusBar
          qth={qth}
          sfft={isSourceRunning ? lastSfft : null}
          smtr={isSourceRunning ? lastSmtr : null}
          engineState={engineState}
          bytesPerSec={bytesPerSec}
          pingRttMs={pingRttMs}
          connected={isConnected}
        />
      )}

      {full && offline && <div className="offline muted">{tr("app.notConnected")}</div>}

      {!field && !full && view !== null && (
        <ActivityView
          key={view}
          module={view}
          decoder={decoders.find((d) => d.module === view)}
          heard={history[view]}
          sfft={isSourceRunning ? lastSfft : null}
          running={isSourceRunning}
          qth={qth}
          nowMs={nowMs}
          backLabel={view === module || module === null ? backLabel : `← ${moduleLabel(module)}`}
          busy={pending !== undefined}
          looking={tuner.browsing !== null && !decoders.find((d) => d.module === view)?.enabled}
          radioHz={radio?.stationHz ?? (tuner.owner === "radio" ? (dialHz ?? null) : null)}
          losing={losing.any}
          onStop={() => (view === module ? void selectActivity(null) : setBrowsing(null))}
          onClear={() => setHistory(({ [view]: _, ...rest }) => rest)}
          fetchPasses={() => {
            const client = clientRef.current;
            return client ? client.satellitePasses() : Promise.reject(new Error("not connected"));
          }}
          onReceive={() => {
            const reason = decoders.find((d) => d.module === view)?.unavailable;
            if (reason) setLastError(`${moduleLabel(view)}: ${reason}`);
            else void selectActivity({ module: view });
          }}
          onSetQth={() => setSettingsOpen(true)}
          onSetLora={(modulation, freqHz) =>
            runRpc((c) => c.setDecoderEnabled(view, true, freqHz, modulation))
          }
        />
      )}

      {!field && !full && (
        <div className="imagery-slot" hidden={view !== "meteor-lrpt" && view !== "noaa-apt"}>
          <Hosted node={imageryHost} />
        </div>
      )}

      {full && !offline && fullTab === "decoders" && (
        <FullDecoders
          engineState={engineState}
          history={history}
          sfft={isSourceRunning ? lastSfft : null}
          scon={lastScon}
          running={isSourceRunning}
          busy={pending !== undefined}
          qth={qth}
          nowMs={nowMs}
          selectedModule={fullDecoderModule}
          onSelectModule={setFullDecoderModule}
          onStartConcurrent={(dec) =>
            runRpc((c) => c.setDecoderEnabled(dec.instance, true, dec.defaultFrequency))
          }
          onStopDecoder={(dec) => runRpc((c) => c.setDecoderEnabled(dec.instance, false))}
          onTuneAndStart={(mod) => {
            const dec = decoders.find((d) => d.module === mod);
            if (dec?.unavailable) {
              setLastError(`${moduleLabel(mod)}: ${dec.unavailable}`);
              return;
            }
            void selectActivity({ module: mod });
          }}
          onSetLora={(instance, options, freqHz) =>
            runRpc((c) => c.setDecoderEnabled(instance, true, freqHz, options))
          }
          onClearHistory={(mod) => setHistory(({ [mod]: _, ...rest }) => rest)}
          fetchPasses={() => {
            const client = clientRef.current;
            return client ? client.satellitePasses() : Promise.reject(new Error("not connected"));
          }}
          onSetQth={() => setSettingsOpen(true)}
          imagery={<Hosted node={imageryHost} />}
        />
      )}

      {full && !offline && fullTab === "map" && (
        <FullMap
          history={history}
          qth={qth}
          nowMs={nowMs}
          running={isSourceRunning}
          busy={pending !== undefined}
          fetchPasses={() => {
            const client = clientRef.current;
            return client ? client.satellitePasses() : Promise.reject(new Error("not connected"));
          }}
          onTuneMeteor={() => {
            setFullDecoderModule("meteor-lrpt");
            void selectActivity({ module: "meteor-lrpt" });
          }}
          onSetQth={() => setSettingsOpen(true)}
        />
      )}

      {full && !offline && fullTab === "history" && (
        <FullHistory
          connected={isConnected}
          queryHistory={(q) => {
            const client = clientRef.current;
            return client ? client.historyQuery(q) : Promise.reject(new Error("not connected"));
          }}
          listRecordings={() => {
            const client = clientRef.current;
            return client ? client.recordingsList() : Promise.reject(new Error("not connected"));
          }}
          loadRecording={async (metaPath) => {
            const client = clientRef.current;
            if (!client) return;
            await client.sigmfLoad(metaPath);
            await refreshState(client);
          }}
          loadPicture={async () => {
            const client = clientRef.current;
            if (!client) return;
            await client.historyPicture();
          }}
          imagery={<Hosted node={imageryHost} />}
        />
      )}

      {full && (
        <CommandPalette
          open={paletteOpen}
          items={paletteItems}
          onClose={() => setPaletteOpen(false)}
          onAction={handlePaletteAction}
        />
      )}

      {field && (
        <FieldShell
          tab={fieldTab}
          onTab={setFieldTab}
          engineState={engineState}
          connState={connState}
          offline={offline}
          errorStrip={errorStrip}
          waitLabel={waiting ? retryLabel : null}
          connectionForm={connectionForm(tr("app.wsUrl"))}
          onCancelConnect={handleDisconnect}
          bytesPerSec={bytesPerSec}
          pingRttMs={pingRttMs}
          thinStream={thinStream}
          recovering={recovering}
          simulated={isSimulated}
          replay={isReplay}
          losing={losing.any}
          tuner={tuner}
          busy={pending !== undefined}
          radioHz={radio?.stationHz ?? null}
          audioPaused={resumeAudioRef.current}
          spectrum={<Hosted node={spectrumHost} />}
          imagery={<Hosted node={imageryHost} />}
          smtr={isSourceRunning ? lastSmtr : null}
          history={history}
          qth={qth}
          nowMs={nowMs}
          stepHz={stepHz}
          onStepChange={setStepHz}
          seekDirection={seekDirection}
          onSeek={(direction) => void handleSeek(direction)}
          onTune={tuneStation}
          onSetMode={handleSetMode}
          onSetSquelch={handleSetSquelch}
          onSetGain={handleSetGain}
          onSetAgc={(on) => runRpc((c) => c.setSourceParam("agc", on, engineState?.selectedSource))}
          audio={audio}
          onToggleAudio={handleToggleAudio}
          onRecord={async (start) => {
            const client = clientRef.current;
            if (!client) return;
            setLastError(null);
            try {
              await (start ? client.sigmfStart() : client.sigmfStop());
            } catch (err) {
              setLastError(err instanceof Error ? err.message : String(err));
            }
            await refreshState(client);
          }}
          onError={setLastError}
          onStartSource={handleStartSource}
          onStopSource={() => void handleStopSource()}
          onStopSweep={() => runRpc((c) => c.stopSweep())}
          onRelease={() => void selectActivity(null)}
          onDecoder={toggleDecoder}
          onSetLora={(instance, modulation, freqHz) =>
            runRpc((c) => c.setDecoderEnabled(instance, true, freqHz, modulation))
          }
          fetchPasses={() => {
            const client = clientRef.current;
            return client ? client.satellitePasses() : Promise.reject(new Error("not connected"));
          }}
          onOpenSettings={() => setSettingsOpen(true)}
        />
      )}

      {firstLaunch && (
        <FirstLaunchModal
          open
          desktop={desktop}
          desktopMode={desktopMode}
          onDesktopModeChange={(next) => switchDesktopMode(next)}
          defaultUrl={desktop ? (loadRemoteUrl(window.localStorage) ?? "") : wsUrl}
          onConnect={(url, typedToken = "") => {
            if (desktop) {
              connectRemote(url, typedToken);
            } else {
              setWsUrl(url);
              connect(url, typedToken);
            }
          }}
          onClose={() => {
            closeFirstLaunch(window.localStorage);
            setFirstLaunch(false);
          }}
        />
      )}

      {engineProblem && !firstLaunch && (
        <DesktopSourceModal
          problem={engineProblem}
          onStart={(device) => void bootEngine(device, true)}
          onUseRemote={() => switchDesktopMode("remote")}
          onClose={() => setEngineProblem(null)}
        />
      )}

      <SettingsModal open={settingsOpen} onClose={() => setSettingsOpen(false)}>
        <section className="settings-section" aria-label={tr("settings.server")}>
          <h3>{tr("settings.server")}</h3>
          {!desktop && offline && (
            <select
              className="select-mono"
              value={selectedPreset}
              onChange={(e) => {
                const chosen = wsPresets.find((p) => p.id === e.target.value);
                if (chosen?.url) setWsUrl(chosen.url);
              }}
              aria-label={tr("settings.serverPreset")}
            >
              {wsPresets.map((preset) => (
                <option key={preset.id} value={preset.id}>
                  {tr(`preset.${preset.id}`)}
                </option>
              ))}
            </select>
          )}
          {connectionForm(tr("settings.serverAddress"), { inSettings: true })}
          {!offline && (
            <div className="settings-row">
              <button type="button" className="btn btn-xs" onClick={handleDisconnect}>
                {tr("settings.disconnect")}
              </button>
              <span className="mono muted">
                {engineState?.selectedSource}
                {engineState?.rigctl?.listening ? ` · rigctl ${engineState.rigctl.port ?? 4532}` : ""}
              </span>
            </div>
          )}
          <label className="settings-check">
            <input type="checkbox" checked={thinStream} onChange={(e) => handleToggleThinStream(e.target.checked)} />
            {tr("settings.lowBandwidth")}
          </label>
        </section>

        <QthSettings station={station} />

        <LanguageSelect />

        <ThemeControl />

        <DiagnosticsBar snapshot={diagnosticsSnapshot} />

        <UpdateCheck />

        <section className="settings-section" aria-label={tr("settings.shortcuts")} hidden={field}>
          <h3>{tr("settings.shortcuts")}</h3>
          <ul className="shortcut-list mono muted">
            <li>
              <kbd className="kbd">←</kbd> / <kbd className="kbd">→</kbd> {tr("shortcut.step", { step: formatStepLabel(stepHz) })}
            </li>
            <li>
              <kbd className="kbd">Shift</kbd> + <kbd className="kbd">←</kbd> / <kbd className="kbd">→</kbd>{" "}
              {tr("shortcut.seek")}
            </li>
            <li>
              <kbd className="kbd">Shift</kbd> + <kbd className="kbd">↑</kbd> / <kbd className="kbd">↓</kbd>{" "}
              {tr("shortcut.fastStep")}
            </li>
            <li>
              <kbd className="kbd">M</kbd> {tr(audio.muted ? "shortcut.unmute" : "shortcut.mute")}
            </li>
            <li>
              <kbd className="kbd">Esc</kbd> {tr("shortcut.escape")}
            </li>
          </ul>
        </section>
      </SettingsModal>

      <GamepadControl
        level={level}
        tab={fieldTab}
        onTab={setFieldTab}
        connected={isConnected}
        running={isSourceRunning || recovering}
        tuner={tuner}
        busy={pending !== undefined}
        engineState={engineState}
        stepHz={stepHz}
        onStepChange={setStepHz}
        onSeek={(direction) => void handleSeek(direction)}
        onTune={tuneStation}
        onSetMode={handleSetMode}
        onSetGain={(key, db) => sendRpc((c) => c.setSourceParam(key, db, engineState?.selectedSource))}
        onSetBandwidth={(hz) => sendRpc((c) => c.setRadioBandwidth(hz, engineState?.radio.instance))}
        onStartSource={handleStartSource}
        onStopSource={() => void handleStopSource()}
        onRelease={() => void selectActivity(null)}
        onDecoder={toggleDecoder}
        audio={audio}
        onToggleAudio={handleToggleAudio}
        onOpenSettings={() => setSettingsOpen(true)}
      />
    </div>
  );
}
