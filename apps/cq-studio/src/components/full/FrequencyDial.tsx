import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import { MAX_FREQ_HZ } from "../../lib/bookmarks";
import { DIAL_DIGITS, dialDigits, stepDigit } from "../../lib/fullTune";
import { tr } from "../../lib/i18n";
import "./full.css";

/** Pointer travel per step when a digit is dragged. */
const DRAG_PX = 8;
/** Wheel travel that counts as one step; a mouse notch is more than this, a trackpad less. */
const WHEEL_STEP = 40;

interface FrequencyDialProps {
  hz: number;
  /** A sweep owns the receiver. */
  locked: boolean;
  onTune: (hz: number) => void;
}

/** The frequency, one control per digit: wheel, drag or arrows; double-click to type. */
export default function FrequencyDial({ hz, locked, onTune }: FrequencyDialProps) {
  const [typed, setTyped] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  // Steps arrive faster than renders: each one starts from the last asked for.
  const valueRef = useRef(hz);
  valueRef.current = hz;
  const lockedRef = useRef(locked);
  lockedRef.current = locked;
  const onTuneRef = useRef(onTune);
  onTuneRef.current = onTune;
  const drag = useRef<{ y: number; hz: number; power: number } | null>(null);

  const set = (next: number) => {
    if (lockedRef.current || next === valueRef.current) return;
    valueRef.current = next;
    onTuneRef.current(next);
  };

  // Not through React: a passive listener could not stop the page from scrolling.
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    let travel = 0;
    const onWheel = (e: WheelEvent) => {
      const power = (e.target as HTMLElement).dataset.power;
      if (power === undefined) return;
      e.preventDefault();
      travel += e.deltaY;
      if (Math.abs(travel) < WHEEL_STEP) return;
      const direction = travel > 0 ? -1 : 1;
      travel = 0;
      set(stepDigit(valueRef.current, Number(power), direction));
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [typed === null]);

  const onPointerDown = (e: PointerEvent<HTMLSpanElement>, power: number) => {
    if (e.button !== 0 || locked) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { y: e.clientY, hz: valueRef.current, power };
  };

  const onPointerMove = (e: PointerEvent<HTMLSpanElement>) => {
    const d = drag.current;
    if (d) set(stepDigit(d.hz, d.power, Math.trunc((d.y - e.clientY) / DRAG_PX)));
  };

  const endDrag = () => {
    drag.current = null;
  };

  const open = () => !locked && setTyped((valueRef.current / 1_000_000).toFixed(6));

  const onKeyDown = (e: KeyboardEvent<HTMLSpanElement>, power: number) => {
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      set(stepDigit(valueRef.current, power, e.key === "ArrowUp" ? 1 : -1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      open();
    }
  };

  const submit = () => {
    const raw = Number(typed?.trim().replace(",", "."));
    setTyped(null);
    if (!Number.isFinite(raw) || raw <= 0) return;
    // As the receiver panel reads it: from 10000 up it is Hz, below it MHz.
    set(Math.min(MAX_FREQ_HZ, Math.round(raw >= 10_000 ? raw : raw * 1_000_000)));
  };

  const digits = dialDigits(hz);
  const significant = digits.search(/[1-9]/);

  return (
    <div className={`dial mono${locked ? " dial-locked" : ""}`} ref={rootRef} role="group" aria-label={tr("vfo.frequency")} data-hz={hz}>
      {locked && <span aria-label={tr("full.locked")}>🔒</span>}
      {typed !== null ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          <input
            className="dial-input mono"
            autoFocus
            inputMode="decimal"
            aria-label={tr("vfo.frequency")}
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            onFocus={(e) => e.target.select()}
            onBlur={() => setTyped(null)}
            onKeyDown={(e) => e.key === "Escape" && setTyped(null)}
          />
        </form>
      ) : (
        <div className="dial-digits" onDoubleClick={open}>
          {[...digits].map((digit, i) => {
            const power = DIAL_DIGITS - 1 - i;
            return (
              <span key={power} className="dial-cell">
                <span
                  className={`dial-digit${significant < 0 || i < significant ? " dial-dim" : ""}`}
                  role="spinbutton"
                  tabIndex={locked ? -1 : 0}
                  aria-label={`${10 ** power} Hz`}
                  aria-valuenow={Number(digit)}
                  aria-disabled={locked || undefined}
                  data-power={power}
                  onPointerDown={(e) => onPointerDown(e, power)}
                  onPointerMove={onPointerMove}
                  onPointerUp={endDrag}
                  onPointerCancel={endDrag}
                  onKeyDown={(e) => onKeyDown(e, power)}
                >
                  {digit}
                </span>
                {power > 0 && power % 3 === 0 && <span className="dial-sep">.</span>}
              </span>
            );
          })}
        </div>
      )}
      <span className="dial-unit">MHz</span>
    </div>
  );
}
