import { useEffect, useRef, useState } from "react";
import type { BridgeRemoteState, DemodMode } from "../bridge/types";
import { BUTTON, startGamepadLoop, stickStepsPerSec, type Axes, type Snapshot } from "../input/gamepadController";
import { activateFocus, clearFocus, moveFocus, openDialog, scrollFocused, type Direction } from "../input/spatialFocus";
import type { TunerOwnership } from "../lib/activity";
import { BOOKMARKS_CHANGED, loadBookmarks, saveBookmarks, toggleQuickBookmark } from "../lib/bookmarks";
import { computeSteppedFrequency } from "../lib/keyboard";
import { TUNING_STEP_OPTIONS } from "../lib/tuningSteps";
import { setUiLevel, type UiLevel } from "../lib/uiLevel";
import { Aim, clampBandwidth, cycle, stepItem } from "../input/gamepadValues";
import type { UseAudioPlayerResult } from "../hooks/useAudioPlayer";
import type { FieldTab } from "./field/FieldShell";
import { GamepadBar, GamepadMap } from "./GamepadHud";

export interface GamepadControlProps {
  level: UiLevel;
  tab: FieldTab;
  onTab: (tab: FieldTab) => void;
  connected: boolean;
  /** The source runs, or is being brought back. */
  running: boolean;
  tuner: TunerOwnership;
  /** A change of activity is under way. */
  busy: boolean;
  engineState: BridgeRemoteState | null;
  stepHz: number;
  onStepChange: (hz: number) => void;
  onSeek: (direction: -1 | 1) => void;
  onTune: (stationHz: number) => Promise<void>;
  onSetMode: (mode: DemodMode) => void;
  onSetGain: (key: string, gainDb: number) => Promise<void>;
  onSetBandwidth: (hz: number) => Promise<void>;
  onStartSource: () => void;
  onStopSource: () => void;
  onRelease: () => void;
  onDecoder: (module: string) => void;
  audio: UseAudioPlayerResult;
  onToggleAudio: (enabled: boolean) => void;
  onOpenSettings: () => void;
}

const TABS: readonly FieldTab[] = ["tune", "decode", "map"];
/** The six a portable receiver is used in. */
const MODES: readonly DemodMode[] = ["NFM", "WFM", "AM", "USB", "LSB", "CW"];
const STEPS = TUNING_STEP_OPTIONS.map((s) => s.hz);
const VOLUME_PER_SEC = 0.8;
const SCROLL_PX_PER_MS = 0.9;

const DIRECTIONS: Record<number, Direction> = {
  [BUTTON.UP]: "up",
  [BUTTON.DOWN]: "down",
  [BUTTON.LEFT]: "left",
  [BUTTON.RIGHT]: "right",
  [BUTTON.STICK_UP]: "up",
  [BUTTON.STICK_DOWN]: "down",
  [BUTTON.STICK_LEFT]: "left",
  [BUTTON.STICK_RIGHT]: "right",
};

/** The activity tabs of the desktop layout: the neighbour that can be picked. */
function clickTab(direction: -1 | 1): void {
  const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>(".tabs .tab:not([aria-haspopup])"));
  let at = tabs.findIndex((t) => t.getAttribute("aria-current") === "page");
  for (let n = 0; n < tabs.length; n += 1) {
    at = at < 0 ? (direction > 0 ? 0 : tabs.length - 1) : (at + direction + tabs.length) % tabs.length;
    const next = tabs[at];
    if (!next.disabled && next.getAttribute("aria-disabled") !== "true") return next.click();
  }
}

/** Gamepad input and its legend, for the Field and Full levels. */
export default function GamepadControl(props: GamepadControlProps) {
  const enabled = props.level !== "simple";
  const level = props.level === "full" ? "full" : "field";
  const [pad, setPad] = useState<Snapshot>({ connected: false, pressed: [] });
  const [focusMode, setFocusMode] = useState(false);
  const [mapOpen, setMapOpen] = useState(false);

  // The loop outlives renders: it reads what is current through these.
  const ref = useRef(props);
  ref.current = props;
  const focusRef = useRef(focusMode);
  focusRef.current = focusMode;
  const aims = useRef({ tune: new Aim(), gain: new Aim(), bandwidth: new Aim() });
  /** Parts of a step the stick has not yet added up to. */
  const travel = useRef({ tune: 0, gain: 0, at: 0 });
  const volume = useRef<number | null>(null);
  const lastDecoder = useRef<string | null>(null);
  lastDecoder.current = props.tuner.module ?? props.tuner.view ?? lastDecoder.current;

  useEffect(() => {
    if (!enabled) return;

    const p = () => ref.current;
    const offset = () => {
      const s = p().engineState;
      return s?.vfos.find((v) => v.name === s.selectedVfo)?.offset ?? 0;
    };
    const stationHz = () => {
      const s = p().engineState;
      return s ? s.centerFreq + offset() : undefined;
    };
    /** A decoder or a sweep owning the receiver locks everything that would move it. */
    const tunable = () =>
      p().connected && p().engineState !== null && !p().busy && p().tuner.owner === "radio" &&
      (p().level === "field" || p().tuner.view === null);

    const tune = (steps: number) => {
      const now = performance.now();
      const current = stationHz();
      if (!tunable() || current === undefined || steps === 0) return;
      const aim = aims.current.tune;
      const next = computeSteppedFrequency(
        aim.base(current, now),
        steps < 0 ? -1 : 1,
        p().stepHz * Math.abs(steps),
        false,
      );
      if (next !== null) aim.send(next, now, (hz) => p().onTune(hz));
    };

    const toggleFocus = () => {
      const next = !focusRef.current;
      focusRef.current = next;
      setFocusMode(next);
      if (next) moveFocus("down");
      else clearFocus();
    };

    const decoderTab = () => (p().level === "field" ? p().tab === "decode" : p().tuner.view !== null);

    const bookmark = () => {
      const s = p().engineState;
      const hz = stationHz();
      if (!s || hz === undefined || !s.radio.mode || p().tuner.owner !== "radio") return;
      saveBookmarks(toggleQuickBookmark(loadBookmarks(), hz, s.radio.mode));
      window.dispatchEvent(new Event(BOOKMARKS_CHANGED));
    };

    const onButton = (button: number) => {
      const direction = DIRECTIONS[button];
      const dialog = openDialog();
      // A dialog takes the controller as it takes the keyboard: nothing behind it moves.
      if (dialog) {
        if (direction) moveFocus(direction);
        else if (button === BUTTON.A) activateFocus();
        else if (button === BUTTON.B || button === BUTTON.VIEW || button === BUTTON.MENU) dialog.close();
        else if (button === BUTTON.R3 && dialog.querySelector(".gp-map")) dialog.close();
        return;
      }

      if (button === BUTTON.L3) return toggleFocus();
      if (button === BUTTON.R3) return setMapOpen(true);
      if (button === BUTTON.MENU) return p().onOpenSettings();
      if (button === BUTTON.LB || button === BUTTON.RB) {
        const dir = button === BUTTON.LB ? -1 : 1;
        if (p().level === "field") p().onTab(cycle(TABS, p().tab, dir));
        else clickTab(dir);
        return;
      }
      if (button === BUTTON.LT || button === BUTTON.RT) {
        if (tunable() && p().engineState?.running) p().onSeek(button === BUTTON.LT ? -1 : 1);
        return;
      }
      if (button === BUTTON.X) {
        const mode = p().engineState?.radio.mode?.toUpperCase() as DemodMode | undefined;
        // SAM is not one of the six: what follows AM follows it.
        if (tunable() && mode) p().onSetMode(cycle(MODES, mode === "SAM" ? "AM" : mode, 1));
        return;
      }
      if (button === BUTTON.Y) {
        if (decoderTab()) {
          const module = p().tuner.view ?? p().tuner.module ?? lastDecoder.current;
          if (module && p().connected && !p().busy) p().onDecoder(module);
        } else if (p().level === "full" || p().tab === "tune") bookmark();
        return;
      }

      if (focusRef.current) {
        if (direction) moveFocus(direction);
        else if (button === BUTTON.A) activateFocus();
        else if (button === BUTTON.B) toggleFocus();
        return;
      }

      if (button === BUTTON.LEFT) return tune(-1);
      if (button === BUTTON.RIGHT) return tune(1);
      if (button === BUTTON.UP || button === BUTTON.DOWN) {
        return p().onStepChange(stepItem(STEPS, p().stepHz, button === BUTTON.UP ? 1 : -1));
      }
      if (button === BUTTON.VIEW && p().level === "field") return setUiLevel("full", window.localStorage);
      if (!p().connected) return;
      if (button === BUTTON.A && !p().busy) {
        if (p().running) p().onStopSource();
        else p().onStartSource();
      }
      if (button === BUTTON.B) {
        const { audio, tuner } = p();
        if (tuner.owner === "decoder" && decoderTab()) p().onRelease();
        else if (audio.enabled) audio.setMuted(!audio.muted);
        else if (tuner.owner === "radio") {
          audio.setMuted(false);
          p().onToggleAudio(true);
        }
      }
    };

    const onAxes = ({ leftX, leftY, rightY }: Axes, dtMs: number) => {
      const now = performance.now();
      const seconds = dtMs / 1000;
      if (focusRef.current || openDialog()) {
        if (rightY) scrollFocused(rightY * dtMs * SCROLL_PX_PER_MS);
        return;
      }
      const t = travel.current;
      if (now - t.at > 200) t.tune = t.gain = 0;
      t.at = now;

      // The stick's stronger axis only, so tuning does not drag the volume along.
      if (Math.abs(leftX) >= Math.abs(leftY)) {
        volume.current = null;
        t.tune += stickStepsPerSec(leftX) * seconds;
        const whole = Math.trunc(t.tune);
        t.tune -= whole;
        tune(whole);
      } else {
        const { audio } = p();
        const next = Math.max(0, Math.min(1, (volume.current ?? audio.volume) - leftY * VOLUME_PER_SEC * seconds));
        volume.current = next;
        audio.setVolume(next);
      }

      const s = p().engineState;
      if (!rightY || !s || !tunable()) return;
      if (p().level === "full") {
        const mode = s.radio.mode;
        const current = s.radio.bandwidth;
        if (!mode || !current) return;
        const aim = aims.current.bandwidth;
        // Proportional: the same push is as useful on CW as on WFM.
        const next = clampBandwidth(mode, aim.base(current, now) * Math.exp(-rightY * seconds));
        if (next !== null) aim.send(next, now, (hz) => p().onSetBandwidth(Math.round(hz)));
      } else {
        const controls = s.hardwareSchema?.controls ?? [];
        const gain = controls.find((c) => c.key !== "agc" && /gain/i.test(c.key));
        if (!gain || gain.disabled || typeof gain.value !== "number") return;
        if (controls.find((c) => c.key === "agc")?.value === true) return;
        const min = gain.min ?? 0;
        const max = gain.max ?? 50;
        const step = gain.step || 1;
        // Three seconds from end to end.
        t.gain -= rightY * ((max - min) / 3) * seconds;
        const whole = Math.trunc(t.gain / step) * step;
        if (!whole) return;
        t.gain -= whole;
        const aim = aims.current.gain;
        const next = Math.max(min, Math.min(max, aim.base(gain.value, now) + whole));
        aim.send(next, now, (v) => p().onSetGain(gain.key, v));
      }
    };

    const stop = startGamepadLoop({
      onButton,
      onAxes,
      onSnapshot: (snapshot) => {
        setPad(snapshot);
        if (snapshot.connected) return;
        focusRef.current = false;
        setFocusMode(false);
        clearFocus();
      },
    });
    return () => {
      stop();
      clearFocus();
      setPad({ connected: false, pressed: [] });
      setFocusMode(false);
      setMapOpen(false);
    };
  }, [enabled]);

  if (!enabled) return null;
  return (
    <>
      <GamepadMap level={level} open={mapOpen} pressed={pad.pressed} onClose={() => setMapOpen(false)} />
      {pad.connected && <GamepadBar level={level} focusMode={focusMode} />}
    </>
  );
}
