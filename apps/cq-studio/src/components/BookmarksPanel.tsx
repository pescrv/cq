import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { DemodMode } from "../bridge/types";
import {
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

export interface BookmarksPanelProps {
  connected: boolean;
  centerFreqHz?: number;
  activeMode?: DemodMode;
  formOpen: boolean;
  onFormOpenChange: (open: boolean) => void;
  onSelectBookmark: (entry: BookmarkEntry) => void;
}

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
      setFormError("Enter a valid frequency in MHz (e.g. 145.500) or Hz.");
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
    <section className="panel panel-bookmarks" aria-label="Frequency bookmarks and ITU Region 1 bandplan">
      <div className="panel-header">
        <span>Bookmarks &amp; Bandplan (ITU R1 · ES)</span>
        <div className="panel-header-actions">
          <span className="mono muted">{userBookmarks.length} saved</span>
          <button
            type="button"
            className="btn btn-xs"
            aria-expanded={formOpen}
            onClick={() => onFormOpenChange(!formOpen)}
          >
            {formOpen ? "Close" : "+ Save"}
          </button>
        </div>
      </div>

      {formOpen && (
        <form className="bookmark-form" onSubmit={handleSubmit} aria-label="Add frequency bookmark">
          <input
            className="url-input bookmark-input-label"
            type="text"
            placeholder="Label (e.g. Local Repeater)"
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            maxLength={64}
            aria-label="Bookmark label"
            autoFocus
          />
          <input
            className="url-input bookmark-input-freq"
            type="text"
            placeholder="MHz or Hz"
            value={freqInput}
            onChange={(e) => setFreqInput(e.target.value)}
            aria-label="Bookmark frequency"
            spellCheck={false}
          />
          <select
            className="select-mono"
            value={mode}
            onChange={(e) => setMode(e.target.value as DemodMode)}
            aria-label="Bookmark demodulation mode"
          >
            {SUPPORTED_DEMOD_MODES.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
          <button type="submit" className="btn btn-primary btn-xs">
            Add
          </button>
          {formError && (
            <span className="bookmark-form-error" role="alert">
              {formError}
            </span>
          )}
        </form>
      )}

      <div className="bookmark-strip" role="group" aria-label="ITU Region 1 quick-jump presets">
        {DEFAULT_BOOKMARKS.map((entry) => (
          <button
            key={entry.id}
            type="button"
            className={`bookmark-chip${isActivePreset(entry) ? " bookmark-chip-active" : ""}`}
            disabled={!connected}
            onClick={() => onSelectBookmark(entry)}
            title={
              entry.notes
                ? `${entry.label} · ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode} (${entry.notes})`
                : `${entry.label} · ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`
            }
            aria-label={`Tune ${entry.label}, ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
          >
            <span className="bookmark-chip-label">{entry.label}</span>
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
              aria-label={`Tune saved bookmark ${entry.label}, ${formatFreqShortMhz(entry.freqHz)} MHz ${entry.mode}`}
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
              aria-label={`Remove bookmark ${entry.label}`}
              title="Remove bookmark"
            >
              ×
            </button>
          </div>
        ))}
      </div>
    </section>
  );
}
