import { useCallback, useEffect, useRef, useState } from "react";
import type { SAUD } from "../bridge/types";

export interface UseAudioPlayerResult {
  enabled: boolean;
  muted: boolean;
  volume: number;
  sampleRateHz: number | null;
  lastSeq: number | null;
  framesPlayed: number;
  setVolume: (vol: number) => void;
  setMuted: (muted: boolean) => void;
  setEnabled: (enabled: boolean) => void;
  pushFrame: (frame: SAUD) => void;
  reset: () => void;
}

const MAX_LEAD_SEC = 0.25;
const MIN_BUFFER_SEC = 0.04;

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

  const [enabled, setEnabledState] = useState(false);
  const [muted, setMutedState] = useState(false);
  const [volume, setVolumeState] = useState(0.7);
  const [sampleRateHz, setSampleRateHz] = useState<number | null>(null);
  const [lastSeq, setLastSeq] = useState<number | null>(null);
  const [framesPlayed, setFramesPlayed] = useState(0);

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
    nextTimeRef.current = ctx.currentTime + MIN_BUFFER_SEC;
    return ctx;
  }, []);

  const setVolume = useCallback((vol: number) => {
    const clamped = Math.min(1, Math.max(0, vol));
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
          void ctx.resume();
        }
      } else if (ctxRef.current && ctxRef.current.state === "running") {
        void ctxRef.current.suspend();
      }
    },
    [ensureContext],
  );

  const pushFrame = useCallback(
    (frame: SAUD) => {
      setSampleRateHz(frame.sampleRateHz);
      setLastSeq(frame.seq);
      if (!enabledRef.current || mutedRef.current) return;

      const ctx = ensureContext();
      const gain = gainRef.current;
      if (!ctx || !gain) return;
      if (ctx.state === "suspended") {
        void ctx.resume();
      }

      const channels = Math.max(1, Math.min(2, frame.channels));
      const frames = frame.frames;
      if (frames <= 0 || frame.sampleRateHz <= 0) return;

      const buffer = ctx.createBuffer(channels, frames, frame.sampleRateHz);
      for (let ch = 0; ch < channels; ch += 1) {
        const out = buffer.getChannelData(ch);
        for (let i = 0; i < frames; i += 1) {
          out[i] = frame.pcm[i * frame.channels + ch] / 32768;
        }
      }

      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(gain);

      const now = ctx.currentTime;
      if (nextTimeRef.current < now || nextTimeRef.current > now + MAX_LEAD_SEC) {
        nextTimeRef.current = now + MIN_BUFFER_SEC;
      }
      source.start(nextTimeRef.current);
      nextTimeRef.current += buffer.duration;

      framesPlayedRef.current += 1;
      if (framesPlayedRef.current % 10 === 0 || framesPlayedRef.current === 1) {
        setFramesPlayed(framesPlayedRef.current);
      }
    },
    [ensureContext],
  );

  const reset = useCallback(() => {
    framesPlayedRef.current = 0;
    nextTimeRef.current = ctxRef.current ? ctxRef.current.currentTime + MIN_BUFFER_SEC : 0;
    setSampleRateHz(null);
    setLastSeq(null);
    setFramesPlayed(0);
  }, []);

  useEffect(() => {
    return () => {
      if (ctxRef.current) {
        void ctxRef.current.close();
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
    setVolume,
    setMuted,
    setEnabled,
    pushFrame,
    reset,
  };
}
