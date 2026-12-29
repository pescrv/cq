import { useSyncExternalStore } from "react";
import { tr } from "../lib/i18n";
import { UI_LEVELS, getUiLevel, setUiLevel, subscribeUiLevel, type UiLevel } from "../lib/uiLevel";

/** Segmented control on wide screens, a dropdown on narrow ones. */
export default function LevelSwitcher() {
  const level = useSyncExternalStore(subscribeUiLevel, getUiLevel);
  const pick = (next: UiLevel) => setUiLevel(next, window.localStorage);
  return (
    <div className="level-switcher">
      <div className="level-segments" role="group" aria-label={tr("level.nav")}>
        {UI_LEVELS.map((l) => (
          <button key={l} type="button" aria-pressed={level === l} onClick={() => pick(l)}>
            {tr(`level.${l}`)}
          </button>
        ))}
      </div>
      <select
        className="select-mono level-select"
        aria-label={tr("level.nav")}
        value={level}
        onChange={(e) => pick(e.target.value as UiLevel)}
      >
        {UI_LEVELS.map((l) => (
          <option key={l} value={l}>
            {tr(`level.${l}`)}
          </option>
        ))}
      </select>
    </div>
  );
}
