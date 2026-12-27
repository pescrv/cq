import { getLang, setLang, tr, type Lang } from "../lib/i18n";

export default function LanguageSelect() {
  return (
    <label className="settings-row">
      {tr("lang.label")}
      <select
        className="select-mono"
        aria-label={tr("lang.label")}
        value={getLang()}
        onChange={(e) => setLang(e.target.value as Lang, window.localStorage)}
      >
        <option value="es">Español</option>
        <option value="en">English</option>
      </select>
    </label>
  );
}
