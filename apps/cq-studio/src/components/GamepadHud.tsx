import { BUTTON } from "../input/gamepadController";
import { tr, type Key } from "../lib/i18n";
import SettingsModal from "./SettingsModal";
import "./gamepad.css";

type Level = "full" | "field";

interface Binding {
  name: string;
  buttons: number[];
  radio?: Key;
  focus?: Key;
}

function bindings(level: Level): Binding[] {
  const { A, B, X, Y, LB, RB, LT, RT, VIEW, MENU, L3, R3, UP, DOWN, LEFT, RIGHT } = BUTTON;
  return [
    { name: "LS ◄►", buttons: [], radio: "pad.tune", focus: "pad.move" },
    { name: "LS ▲▼", buttons: [], radio: "pad.volume", focus: "pad.move" },
    { name: "RS ▲▼", buttons: [], radio: level === "full" ? "pad.bandwidth" : "pad.gain", focus: "pad.scroll" },
    { name: "D-Pad ◄►", buttons: [LEFT, RIGHT], radio: "pad.tune", focus: "pad.move" },
    { name: "D-Pad ▲▼", buttons: [UP, DOWN], radio: "pad.step", focus: "pad.move" },
    { name: "LT/RT", buttons: [LT, RT], radio: "pad.seek", focus: "pad.seek" },
    { name: "LB/RB", buttons: [LB, RB], radio: "pad.tabs", focus: "pad.tabs" },
    { name: "A", buttons: [A], radio: "pad.startStop", focus: "pad.select" },
    { name: "B", buttons: [B], radio: "pad.muteBack", focus: "pad.back" },
    { name: "X", buttons: [X], radio: "pad.mode", focus: "pad.mode" },
    { name: "Y", buttons: [Y], radio: "pad.decodeSave", focus: "pad.decodeSave" },
    // Full's command palette does not exist yet.
    { name: "View", buttons: [VIEW], radio: level === "field" ? "pad.level" : undefined, focus: "pad.back" },
    { name: "Menu", buttons: [MENU], radio: "pad.settings", focus: "pad.back" },
    { name: "L3", buttons: [L3], radio: "pad.focus", focus: "pad.radio" },
    { name: "R3", buttons: [R3], radio: "pad.controls", focus: "pad.controls" },
  ];
}

/** The one-line legend. */
export function GamepadBar({ level, focusMode }: { level: Level; focusMode: boolean }) {
  const items: [string, Key][] = focusMode
    ? [
        ["LS/D-Pad", "pad.move"],
        ["A", "pad.select"],
        ["B", "pad.back"],
        ["RS", "pad.scroll"],
        ["LB/RB", "pad.tabs"],
      ]
    : [
        ["LB/RB", "pad.tabs"],
        ["LS/D-Pad", "pad.tune"],
        ["LT/RT", "pad.seek"],
        ["A", "pad.startStop"],
        ["B", "pad.muteBack"],
        ["X", "pad.mode"],
        ["Y", "pad.decodeSave"],
        ["RS", level === "full" ? "pad.bandwidth" : "pad.gain"],
      ];
  const item = ([button, key]: [string, Key]) => (
    <span key={button}>
      <kbd>{button}</kbd>
      {tr(key)}
    </span>
  );
  return (
    <footer className="gp-bar" data-mode={focusMode ? "focus" : "radio"}>
      <strong>{tr(focusMode ? "pad.focus" : "pad.radio")}</strong>
      {items.map(item)}
      <span className="gp-grow" />
      {item(["L3", focusMode ? "pad.radio" : "pad.focus"])}
      {item(["R3", "pad.controls"])}
    </footer>
  );
}

/** The full map, with what is being pressed lit up. */
export function GamepadMap(props: { level: Level; open: boolean; pressed: readonly number[]; onClose: () => void }) {
  return (
    // Keys pressed in here are not for the radio behind.
    <div onKeyDown={(e) => e.stopPropagation()}>
      <SettingsModal open={props.open} title={tr("pad.title")} onClose={props.onClose}>
        <table className="gp-map">
          <thead>
            <tr>
              <th>{tr("pad.button")}</th>
              <th>{tr("pad.radio")}</th>
              <th>{tr("pad.focus")}</th>
            </tr>
          </thead>
          <tbody>
            {bindings(props.level).map((row) => (
              <tr key={row.name} className={row.buttons.some((b) => props.pressed.includes(b)) ? "gp-on" : undefined}>
                <td className="mono">{row.name}</td>
                <td>{row.radio ? tr(row.radio) : "—"}</td>
                <td>{row.focus ? tr(row.focus) : "—"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </SettingsModal>
    </div>
  );
}
