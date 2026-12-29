/**
 * Standard XInput / Xbox / ROG Ally controller engine over the browser Gamepad API, ported
 * from SDRStudio. Linux WebKit2GTK may not expose that API; there is no native reader here.
 */

export const BUTTON = {
  A: 0,
  B: 1,
  X: 2,
  Y: 3,
  LB: 4,
  RB: 5,
  LT: 6,
  RT: 7,
  VIEW: 8,
  MENU: 9,
  L3: 10,
  R3: 11,
  UP: 12,
  DOWN: 13,
  LEFT: 14,
  RIGHT: 15,
  /** The left stick read as four buttons, for moving focus. */
  STICK_UP: 100,
  STICK_DOWN: 101,
  STICK_LEFT: 102,
  STICK_RIGHT: 103,
} as const;

export const DEADZONE = 0.2;
export const TRIGGER_THRESHOLD = 0.55;
export const STICK_DIRECTION_THRESHOLD = 0.5;
export const REPEAT_DELAY_MS = 280;
export const REPEAT_INTERVAL_MS = 130;

/** Held, these act again. Triggers do not: a second seek press cancels the seek. */
const REPEATABLE: ReadonlySet<number> = new Set([
  BUTTON.UP,
  BUTTON.DOWN,
  BUTTON.LEFT,
  BUTTON.RIGHT,
  BUTTON.STICK_UP,
  BUTTON.STICK_DOWN,
  BUTTON.STICK_LEFT,
  BUTTON.STICK_RIGHT,
]);

/** Below the deadzone is zero; the rest is rescaled to 0..1. */
export function applyDeadzone(raw: number, deadzone = DEADZONE): number {
  const abs = Math.abs(raw);
  if (!(abs > deadzone)) return 0;
  return Math.sign(raw) * Math.min(1, (abs - deadzone) / (1 - deadzone));
}

/**
 * Tuning speed for a stick position: under one step per second near the centre, 17.5 at full
 * tilt. `filtered` has the deadzone already applied.
 */
export function stickStepsPerSec(filtered: number): number {
  const mag = Math.min(1, Math.abs(filtered));
  return Math.sign(filtered) * (1.5 * mag + 16 * mag ** 2.6);
}

export interface Axes {
  leftX: number;
  leftY: number;
  rightX: number;
  rightY: number;
}

export function stickDirection(x: number, y: number): number | null {
  if (Math.max(Math.abs(x), Math.abs(y)) < STICK_DIRECTION_THRESHOLD) return null;
  if (Math.abs(x) > Math.abs(y)) return x < 0 ? BUTTON.STICK_LEFT : BUTTON.STICK_RIGHT;
  return y < 0 ? BUTTON.STICK_UP : BUTTON.STICK_DOWN;
}

export interface InputHandlers {
  /** A press, and then each repeat while held. */
  onButton: (button: number, repeat: boolean) => void;
  /** Deadzone-filtered sticks, every frame one is off centre. */
  onAxes: (axes: Axes, dtMs: number) => void;
}

/** Press edges and hold-to-repeat. */
export class GamepadInputProcessor {
  private held = new Map<number, { since: number; last: number }>();

  reset(): void {
    this.held.clear();
  }

  /** Buttons already down when the controller appears: they do nothing until pressed again. */
  prime(pressed: readonly number[]): void {
    this.held = new Map(pressed.map((b) => [b, { since: Infinity, last: Infinity }]));
  }

  process(pressed: readonly number[], raw: Axes, nowMs: number, dtMs: number, handlers: InputHandlers): void {
    const axes: Axes = {
      leftX: applyDeadzone(raw.leftX),
      leftY: applyDeadzone(raw.leftY),
      rightX: applyDeadzone(raw.rightX),
      rightY: applyDeadzone(raw.rightY),
    };
    const stick = stickDirection(raw.leftX, raw.leftY);
    const current = new Set(stick === null ? pressed : [...pressed, stick]);

    for (const button of this.held.keys()) if (!current.has(button)) this.held.delete(button);
    for (const button of current) {
      const state = this.held.get(button);
      if (!state) {
        this.held.set(button, { since: nowMs, last: nowMs });
        handlers.onButton(button, false);
      } else if (
        REPEATABLE.has(button) &&
        nowMs - state.since >= REPEAT_DELAY_MS &&
        nowMs - state.last >= REPEAT_INTERVAL_MS
      ) {
        state.last = nowMs;
        handlers.onButton(button, true);
      }
    }

    if (axes.leftX || axes.leftY || axes.rightX || axes.rightY) handlers.onAxes(axes, dtMs);
  }
}

export interface Snapshot {
  connected: boolean;
  pressed: number[];
}

export interface LoopHandlers extends InputHandlers {
  /** Called when the connection or the set of held buttons changes. */
  onSnapshot: (snapshot: Snapshot) => void;
}

function pressedButtons(pad: Gamepad): number[] {
  const pressed: number[] = [];
  pad.buttons.forEach((b, i) => {
    const trigger = i === BUTTON.LT || i === BUTTON.RT;
    // A trigger reports `pressed` from its first millimetre: only its travel counts.
    if (trigger ? b.value >= TRIGGER_THRESHOLD : b.pressed || b.value >= 0.5) pressed.push(i);
  });
  return pressed;
}

/** Polls the first connected pad every animation frame. Returns the cleanup. */
export function startGamepadLoop(handlers: LoopHandlers): () => void {
  if (typeof navigator === "undefined" || !navigator.getGamepads) return () => {};
  const processor = new GamepadInputProcessor();
  let frame = 0;
  let last = performance.now();
  let index: number | null = null;
  let held = "";

  const tick = (now: number) => {
    const dtMs = Math.max(0, Math.min(100, now - last));
    last = now;
    const pads = Array.from(navigator.getGamepads()).filter((p): p is Gamepad => Boolean(p?.connected));
    const pad = pads.find((p) => p.mapping === "standard") ?? pads[0];

    if (!pad) {
      if (index !== null) {
        index = null;
        processor.reset();
        handlers.onSnapshot({ connected: false, pressed: [] });
      }
    } else {
      const pressed = pressedButtons(pad);
      const axes: Axes = {
        leftX: pad.axes[0] ?? 0,
        leftY: pad.axes[1] ?? 0,
        rightX: pad.axes[2] ?? 0,
        rightY: pad.axes[3] ?? 0,
      };
      // The press that wakes a browser's Gamepad API must not start or stop anything.
      if (index !== pad.index) {
        index = pad.index;
        processor.prime(pressed);
        held = "?";
      }
      processor.process(pressed, axes, now, dtMs, handlers);
      if (pressed.join() !== held) {
        held = pressed.join();
        handlers.onSnapshot({ connected: true, pressed });
      }
    }
    frame = window.requestAnimationFrame(tick);
  };
  frame = window.requestAnimationFrame(tick);
  return () => window.cancelAnimationFrame(frame);
}
