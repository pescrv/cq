import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { DemodMode } from "../bridge/types";
import {
  BOOKMARKS_CHANGED,
  DEFAULT_BOOKMARKS,
  SUPPORTED_DEMOD_MODES,
  addBookmark,
  formatFreqShortMhz,
  loadBookmarks,
  parseFreqInputHz,
  removeBookmark,
  saveBookmarks,
  type BookmarkEntry,
} from "../lib/bookmarks";
import { tr, type Key } from "../lib/i18n";

export interface BookmarksPanelProps {
  connected: boolean;
  centerFreqHz?: number;
  activeMode?: DemodMode;
  formOpen: boolean;
  onFormOpenChange: (open: boolean) => void;
  onSelectBookmark: (entry: BookmarkEntry) => void;
}

const presetLabel = (entry: BookmarkEntry) => tr(`bookmark.${entry.id}` as Key);

/**
 * Offline-first ITU Region 1 (ES) bandplan quick-jump presets and
 * localStorage-backed user frequency bookmarks.
 */
export default function BookmarksPanel({
  connected,
  centerFreqHz,
  activeMode = "NFM",
  formOpen,
  onFormOpenChange,
  onSelectBookmark,
}: BookmarksPanelProps) {
  const [userBookmarks, setUserBookmarks] = useState<BookmarkEntry[]>(() => loadBookmarks());
  const [label, setLabel] = useState("");
  const [freqInput, setFreqInput] = useState("");
  const [mode, setMode] = useState<DemodMode>(activeMode);
  const [formError, setFormError] = useState<string | null>(null);

  useEffect(() => {
    const reload = () => setUserBookmarks(loadBookmarks());
    window.addEventListener(BOOKMARKS_CHANGED, reload);
    return () => window.removeEventListener(BOOKMARKS_CHANGED, reload);
  }, []);

  useEffect(() => {
    saveBookmarks(userBookmarks);
  }, [userBookmarks]);

  useEffect(() => {
    if (formOpen) {
      if (centerFreqHz !== undefined && Number.isFinite(centerFreqHz) && !freqInput) {
        setFreqInput((centerFreqHz / 1_000_000).toFixed(6));
      }
      setMode(activeMode);
      setFormError(null);
    }
  }, [formOpen, centerFreqHz, activeMode, freqInput]);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const freqHz = parseFreqInputHz(freqInput);
    if (freqHz === null) {
      setFormError(tr("bookmarks.invalidFreq"));
      return;
    }
    const result = addBookmark(userBookmarks, {
      label,
      freqHz,
      mode,
      category: "Saved",
    });
    if (result.error) {
      setFormError(result.error);
      return;
    }
    setUserBookmarks(result.bookmarks);
    setLabel("");
    setFreqInput("");
    setFormError(null);
    onFormOpenChange(false);
  };

  const handleRemove = (id: string) => {
    setUserBookmarks((prev) => removeBookmark(prev, id));
  };

  const isActivePreset = (entry: BookmarkEntry) =>
    centerFreqHz !== undefined &&
    Math.abs(centerFreqHz - entry.freqHz) < 50 &&
    activeMode.toUpperCase() === entry.mode;

  return (
    <section className="panel panel-bookmarks" aria-label={tr("bookmarks.section")}>
      <div className="bookmarks-head">{tr("bookmarks.section")}</div>
      {formOpen && (
        <form className="bookmark-form" onSubmit={handleSubmit} aria-label={tr("bookmarks.add")}>
          <input
            className="url-input bookmark-input-label"
            type="text"
            placeholder={tr("bookmarks.name")}
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            maxLength={64}
            aria-label={tr("bookmarks.nameLabel")}
            autoFocus
          />
          <input
            className="url-input bookmark-input-freq"
            type="text"
            placeholder={tr("bookmarks.freq")}
            value={freqInput}
            onChange={(e) => setFreqInput(e.target.value)}
            aria-label={tr("bookmarks.freqLabel")}
            spellCheck={false}
          />
          <select
            className="select-mono"
            value={mode}
            onChange={(e) => setMode(e.target.value as DemodMode)}
            aria-label={tr("bookmarks.mode")}
          >
            {SUPPORTED_DEMOD_MODES.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
          <button type="submit" className="btn btn-primary btn-xs">
            {tr("bookmarks.submit")}
          </button>
          {formError && (
            <span className="bookmark-form-error" role="alert">
              {formError}
            </span>
          )}
        </form>
      )}

      <div className="bookmark-strip" role="group" aria-label={tr("bookmarks.presets")}>
        {DEFAULT_BOOKMARKS.map((entry) => (
          <button
            key={entry.id}
            type="button"
            className={`bookmark-chip${isActivePreset(entry) ? " bookmark-chip-active" : ""}`}
            disabled={!connected}
            onClick={() => onSelectBookmark(entry)}
            title={`${presetLabel(entry)} · ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
            aria-label={`${tr("bookmarks.tune", { name: presetLabel(entry) })}, ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
          >
            <span className="bookmark-chip-label">{presetLabel(entry)}</span>
            <span className="bookmark-chip-meta mono">
              {formatFreqShortMhz(entry.freqHz)} {entry.mode}
            </span>
          </button>
        ))}

        {userBookmarks.map((entry) => (
          <div
            key={entry.id}
            className={`bookmark-chip bookmark-chip-user${isActivePreset(entry) ? " bookmark-chip-active" : ""}`}
          >
            <button
              type="button"
              className="bookmark-chip-tune"
              disabled={!connected}
              onClick={() => onSelectBookmark(entry)}
              title={`${entry.label} · ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
              aria-label={`${tr("bookmarks.tuneSaved", { name: entry.label })}, ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
            >
              <span className="bookmark-chip-label">{entry.label}</span>
              <span className="bookmark-chip-meta mono">
                {formatFreqShortMhz(entry.freqHz)} {entry.mode}
              </span>
            </button>
            <button
              type="button"
              className="bookmark-chip-remove"
              onClick={() => handleRemove(entry.id)}
              aria-label={tr("bookmarks.removeNamed", { name: entry.label })}
              title={tr("bookmarks.remove")}
            >
              ×
            </button>
          </div>
        ))}

        <button
          type="button"
          className="bookmark-chip bookmark-chip-add"
          aria-expanded={formOpen}
          aria-label={tr(formOpen ? "bookmarks.close" : "bookmarks.saveThis")}
          onClick={() => onFormOpenChange(!formOpen)}
        >
          {tr(formOpen ? "app.cancel" : "bookmarks.save")}
        </button>
      </div>
    </section>
  );
}
