import { type FormEvent, useEffect, useRef, useState } from "react";
import {
  THEME_PRESETS,
  YAESU_THEME_URL,
  applyThemeLink,
  clearStoredThemeUrl,
  formatThemeDisplayName,
  matchThemePreset,
  removeThemeLink,
  resolveInitialTheme,
  saveStoredThemeUrl,
  validateThemeUrl,
  type ThemePresetId,
} from "../lib/themeLoader";

type ThemeStatus =
  | { kind: "default" }
  | { kind: "loading"; url: string }
  | { kind: "loaded"; url: string; source: "query" | "storage" | "user" }
  | { kind: "error"; message: string };

export default function ThemeControl() {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const initialRef = useRef<ReturnType<typeof resolveInitialTheme> | null>(null);
  if (initialRef.current === null) {
    initialRef.current = resolveInitialTheme();
  }
  const initial = initialRef.current;

  const [activeUrl, setActiveUrl] = useState<string | null>(initial.url);
  const [preset, setPreset] = useState<ThemePresetId>(() =>
    matchThemePreset(initial.url),
  );
  const [urlInput, setUrlInput] = useState<string>(() =>
    matchThemePreset(initial.url) === "custom" ? (initial.url ?? "") : "",
  );
  const [queryWarning, setQueryWarning] = useState<string | null>(() =>
    initial.rejectedQueryUrl
      ? `Ignored unsafe ?theme= URL "${initial.rejectedQueryUrl}".`
      : null,
  );
  const [status, setStatus] = useState<ThemeStatus>(() =>
    initial.url ? { kind: "loading", url: initial.url } : { kind: "default" },
  );

  const applyUrl = (
    rawUrl: string,
    opts: { persist: boolean; source: "query" | "storage" | "user" },
  ) => {
    const valid = validateThemeUrl(rawUrl);
    if (!valid) {
      setStatus({
        kind: "error",
        message:
          "Invalid theme URL. Use https://, http://localhost / http://127.0.0.1, or a relative .css path.",
      });
      return;
    }

    setStatus({ kind: "loading", url: valid });
    const result = applyThemeLink(valid, {
      onLoad: (loadedUrl) => {
        setActiveUrl(loadedUrl);
        if (opts.persist) {
          saveStoredThemeUrl(loadedUrl);
        }
        setStatus({ kind: "loaded", url: loadedUrl, source: opts.source });
      },
      onError: (_failedUrl, message) => {
        setActiveUrl(null);
        setStatus({ kind: "error", message });
      },
    });

    if (!result.ok) {
      setStatus({ kind: "error", message: result.error ?? "Failed to apply theme." });
    }
  };

  useEffect(() => {
    if (!initial.url) return;
    const source = initial.source === "query" ? "query" : "storage";
    applyUrl(initial.url, { persist: false, source });
    // Run once on mount to apply ?theme= or stored theme.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleReset = () => {
    removeThemeLink();
    clearStoredThemeUrl();
    setActiveUrl(null);
    setPreset("default");
    setUrlInput("");
    setQueryWarning(null);
    setStatus({ kind: "default" });
  };

  const handlePresetChange = (next: ThemePresetId) => {
    setQueryWarning(null);
    setPreset(next);
    if (next === "default") {
      handleReset();
      return;
    }
    if (next === "yaesu") {
      applyUrl(YAESU_THEME_URL, { persist: true, source: "user" });
      return;
    }
    // Custom mode: keep active theme until Apply is pressed, and focus input.
    window.requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
  };

  const handleApplySubmit = (e: FormEvent) => {
    e.preventDefault();
    setQueryWarning(null);
    const trimmed = urlInput.trim();
    if (!trimmed) {
      handleReset();
      return;
    }
    const matched = matchThemePreset(trimmed);
    setPreset(matched);
    applyUrl(trimmed, { persist: true, source: "user" });
  };

  const showCustomInput = preset === "custom";
  const showReset =
    activeUrl !== null ||
    preset !== "default" ||
    status.kind === "error" ||
    queryWarning !== null;

  return (
    <section className="theme-bar" aria-label="Studio theme">
      <div className="theme-controls">
        <label className="theme-label mono muted" htmlFor="cq-theme-preset">
          Theme
        </label>
        <select
          id="cq-theme-preset"
          className="select-mono theme-select"
          value={preset}
          onChange={(e) => handlePresetChange(e.target.value as ThemePresetId)}
          aria-label="Theme preset"
        >
          {THEME_PRESETS.map((item) => (
            <option key={item.id} value={item.id}>
              {item.label}
            </option>
          ))}
        </select>

        {showCustomInput && (
          <form className="theme-url-form" onSubmit={handleApplySubmit}>
            <input
              ref={inputRef}
              className="url-input theme-url-input"
              type="text"
              value={urlInput}
              onChange={(e) => setUrlInput(e.target.value)}
              placeholder="https://gist.githubusercontent.com/.../theme.css"
              aria-label="Custom CSS theme URL"
              spellCheck={false}
            />
            <button type="submit" className="btn btn-xs btn-primary">
              Apply
            </button>
          </form>
        )}

        {showReset && (
          <button type="button" className="btn btn-xs" onClick={handleReset}>
            Reset
          </button>
        )}
      </div>

      <div className="theme-status mono">
        {queryWarning && (
          <span className="text-danger" role="alert">
            {queryWarning}
          </span>
        )}
        {status.kind === "default" && !queryWarning && (
          <span className="muted">Default theme</span>
        )}
        {status.kind === "loading" && (
          <span className="theme-status-loading" role="status">
            Loading {formatThemeDisplayName(status.url)}…
          </span>
        )}
        {status.kind === "loaded" && (
          <span
            className="theme-status-loaded"
            role="status"
            title={status.url}
          >
            Active: {formatThemeDisplayName(status.url)}
            {status.source === "query" ? " (?theme)" : ""}
          </span>
        )}
        {status.kind === "error" && (
          <span className="text-danger" role="alert">
            {status.message}
          </span>
        )}
      </div>
    </section>
  );
}
