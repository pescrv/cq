import { useCallback, useEffect, useRef, useState } from "react";
import type { SAUD } from "../bridge/types";
import {
  AUDIO_MIN_BUFFER_SEC,
  clampVolume,
  computeAudioStartTime,
  computeAvailableAudioFrames,
  fillPcm16Channel,
} from "../lib/audio";

export interface UseAudioPlayerResult {
  enabled: boolean;
  muted: boolean;
  volume: number;
  sampleRateHz: number | null;
  lastSeq: number | null;
  framesPlayed: number;
  queuedMs: number | null;
  underruns: number;
  setVolume: (vol: number) => void;
  setMuted: (muted: boolean) => void;
  setEnabled: (enabled: boolean) => void;
  pushFrame: (frame: SAUD) => void;
  reset: () => void;
}

/**
 * Zero-dependency Web Audio API sink for live interleaved PCM16 `SAUD` frames.
 * Produces silence when no live `SAUD` frames arrive.
 */
export function useAudioPlayer(): UseAudioPlayerResult {
  const ctxRef = useRef<AudioContext | null>(null);
  const gainRef = useRef<GainNode | null>(null);
  const nextTimeRef = useRef<number>(0);
  const enabledRef = useRef(false);
  const mutedRef = useRef(false);
  const volumeRef = useRef(0.7);
  const framesPlayedRef = useRef(0);
  const underrunsRef = useRef(0);

  const [enabled, setEnabledState] = useState(false);
  const [muted, setMutedState] = useState(false);
  const [volume, setVolumeState] = useState(0.7);
  const [sampleRateHz, setSampleRateHz] = useState<number | null>(null);
  const [lastSeq, setLastSeq] = useState<number | null>(null);
  const [framesPlayed, setFramesPlayed] = useState(0);
  const [queuedMs, setQueuedMs] = useState<number | null>(null);
  const [underruns, setUnderruns] = useState(0);

  const ensureContext = useCallback(() => {
    if (ctxRef.current) return ctxRef.current;
    const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
    if (!AudioCtx) return null;
    const ctx = new AudioCtx();
    const gain = ctx.createGain();
    gain.gain.value = mutedRef.current ? 0 : volumeRef.current;
    gain.connect(ctx.destination);
    ctxRef.current = ctx;
    gainRef.current = gain;
    nextTimeRef.current = ctx.currentTime + AUDIO_MIN_BUFFER_SEC;
    return ctx;
  }, []);

  const setVolume = useCallback((vol: number) => {
    const clamped = clampVolume(vol);
    volumeRef.current = clamped;
    setVolumeState(clamped);
    if (gainRef.current && !mutedRef.current) {
      gainRef.current.gain.value = clamped;
    }
  }, []);

  const setMuted = useCallback((nextMuted: boolean) => {
    mutedRef.current = nextMuted;
    setMutedState(nextMuted);
    if (gainRef.current) {
      gainRef.current.gain.value = nextMuted ? 0 : volumeRef.current;
    }
  }, []);

  const setEnabled = useCallback(
    (nextEnabled: boolean) => {
      enabledRef.current = nextEnabled;
      setEnabledState(nextEnabled);
      if (nextEnabled) {
        const ctx = ensureContext();
        if (ctx && ctx.state === "suspended") {
          void ctx.resume().catch(() => {});
        }
      } else if (ctxRef.current && ctxRef.current.state === "running") {
        void ctxRef.current.suspend().catch(() => {});
      }
    },
    [ensureContext],
  );

  const pushFrame = useCallback(
    (frame: SAUD) => {
      if (Number.isFinite(frame.sampleRateHz) && frame.sampleRateHz > 0) {
        setSampleRateHz(frame.sampleRateHz);
      }
      if (Number.isFinite(frame.seq)) {
        setLastSeq(frame.seq);
      }
      if (!enabledRef.current || mutedRef.current) return;

      const ctx = ensureContext();
      const gain = gainRef.current;
      if (!ctx || !gain) return;
      if (ctx.state === "suspended") {
        void ctx.resume().catch(() => {});
      }

      const frames = computeAvailableAudioFrames(frame);
      if (frames <= 0) return;
      const channels = Math.max(1, Math.min(2, frame.channels));

      const buffer = ctx.createBuffer(channels, frames, frame.sampleRateHz);
      for (let ch = 0; ch < channels; ch += 1) {
        fillPcm16Channel(frame.pcm, frame.channels, ch, frames, buffer.getChannelData(ch));
      }

      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(gain);

      const wasUnderrun = framesPlayedRef.current > 0 && nextTimeRef.current < ctx.currentTime;
      const { startTimeSec, nextTimeSec } = computeAudioStartTime(
        ctx.currentTime,
        nextTimeRef.current,
        buffer.duration,
      );
      source.start(startTimeSec);
      nextTimeRef.current = nextTimeSec;

      if (wasUnderrun) {
        underrunsRef.current += 1;
        setUnderruns(underrunsRef.current);
      }

      framesPlayedRef.current += 1;
      if (wasUnderrun || framesPlayedRef.current % 10 === 0 || framesPlayedRef.current === 1) {
        setFramesPlayed(framesPlayedRef.current);
        setQueuedMs(Math.max(0, Math.round((nextTimeSec - ctx.currentTime) * 1000)));
      }
    },
    [ensureContext],
  );

  const reset = useCallback(() => {
    framesPlayedRef.current = 0;
    underrunsRef.current = 0;
    nextTimeRef.current = ctxRef.current ? ctxRef.current.currentTime + AUDIO_MIN_BUFFER_SEC : 0;
    setSampleRateHz(null);
    setLastSeq(null);
    setFramesPlayed(0);
    setQueuedMs(null);
    setUnderruns(0);
  }, []);

  useEffect(() => {
    return () => {
      if (ctxRef.current) {
        void ctxRef.current.close().catch(() => {});
        ctxRef.current = null;
        gainRef.current = null;
      }
    };
  }, []);

  return {
    enabled,
    muted,
    volume,
    sampleRateHz,
    lastSeq,
    framesPlayed,
    queuedMs,
    underruns,
    setVolume,
    setMuted,
    setEnabled,
    pushFrame,
    reset,
  };
}
