import { useEffect, useMemo, useRef, useState } from "react";
import {
  filterPaletteItems,
  type CommandPaletteAction,
  type CommandPaletteItem,
} from "../../lib/fullWorkspace";
import "./full-u8.css";

interface CommandPaletteProps {
  open: boolean;
  items: readonly CommandPaletteItem[];
  onClose: () => void;
  onAction: (action: CommandPaletteAction) => void;
}

export default function CommandPalette({
  open,
  items,
  onClose,
  onAction,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);

  const filtered = useMemo(() => filterPaletteItems(items, query), [items, query]);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    const id = window.requestAnimationFrame(() => inputRef.current?.focus());
    return () => window.cancelAnimationFrame(id);
  }, [open]);

  useEffect(() => {
    setActiveIndex((prev) => (filtered.length === 0 ? 0 : Math.min(prev, filtered.length - 1)));
  }, [filtered.length]);

  useEffect(() => {
    if (!open) return;
    const row = listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]');
    row?.scrollIntoView({ block: "nearest" });
  }, [activeIndex, open]);

  if (!open) return null;

  const commit = (item: CommandPaletteItem | undefined) => {
    if (!item) return;
    onClose();
    onAction(item.action);
  };

  return (
    <div
      className="cmdk-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="cmdk-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
      >
        <input
          ref={inputRef}
          className="cmdk-input"
          type="text"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActiveIndex(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              onClose();
            } else if (e.key === "ArrowDown") {
              e.preventDefault();
              setActiveIndex((i) => (filtered.length ? (i + 1) % filtered.length : 0));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setActiveIndex((i) =>
                filtered.length ? (i - 1 + filtered.length) % filtered.length : 0,
              );
            } else if (e.key === "Enter") {
              e.preventDefault();
              commit(filtered[activeIndex]);
            }
          }}
          placeholder="Frequency (e.g. 145.8), bookmark, decoder, command…"
          spellCheck={false}
          autoComplete="off"
        />
        <div ref={listRef} className="cmdk-list" role="listbox">
          {filtered.map((item, idx) => (
            <button
              key={item.id}
              type="button"
              role="option"
              aria-selected={idx === activeIndex}
              className="cmdk-item"
              onMouseEnter={() => setActiveIndex(idx)}
              onClick={() => commit(item)}
            >
              <span className="cmdk-item-left">
                <span className="cmdk-cat mono">{item.category}</span>
                <span className="cmdk-label">{item.label}</span>
              </span>
              <span className="cmdk-detail mono">
                {item.detail ? item.detail : null}
                {item.shortcut ? (
                  <kbd className="kbd" style={{ marginLeft: item.detail ? 8 : 0 }}>
                    {item.shortcut}
                  </kbd>
                ) : null}
              </span>
            </button>
          ))}
          {filtered.length === 0 && <div className="cmdk-empty">No matching commands</div>}
        </div>
      </div>
    </div>
  );
}
