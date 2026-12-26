import { useEffect, useRef, useState } from "react";
import type { DecoderStatus } from "../bridge/types";
import { MORE, TABS, moduleLabel, tabOf } from "../lib/activity";

interface ActivityTabsProps {
  /** Module that owns the radio, or `null` when it is a radio. */
  module: string | null;
  decoders: readonly DecoderStatus[];
  /** Connected, source running and no switch in progress. */
  ready: boolean;
  onSelect: (module: string | null) => void;
}

/** The selected tab is what the radio is doing. */
export default function ActivityTabs({ module, decoders, ready, onSelect }: ActivityTabsProps) {
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const tab = tabOf(module);

  useEffect(() => {
    if (!menuOpen) return;
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent ? e.key === "Escape" : !menuRef.current?.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("pointerdown", close);
    document.addEventListener("keydown", close);
    return () => {
      document.removeEventListener("pointerdown", close);
      document.removeEventListener("keydown", close);
    };
  }, [menuOpen]);

  const find = (m: string) => decoders.find((d) => d.module === m);
  const blocked = (m: string) => {
    const dec = find(m);
    return !ready || !dec || (!dec.enabled && dec.unavailable !== undefined);
  };

  const button = (id: string, label: string, target: string | null, disabled: boolean) => (
    <button
      key={id}
      type="button"
      className="tab"
      aria-current={tab === id ? "page" : undefined}
      disabled={disabled && tab !== id}
      title={target ? find(target)?.unavailable : undefined}
      onClick={() => {
        if (tab !== id) onSelect(target);
      }}
    >
      {label}
    </button>
  );

  return (
    <nav className="tabs" aria-label="Activity">
      {button("radio", "Radio", null, !ready)}
      {TABS.map((t) => button(t.tab, t.label, t.module, blocked(t.module)))}
      <div className="tab-more" ref={menuRef}>
        <button
          type="button"
          className="tab"
          aria-current={tab === "more" ? "page" : undefined}
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          disabled={!ready}
          onClick={() => setMenuOpen((v) => !v)}
        >
          {tab === "more" && module ? moduleLabel(module) : "More"} ▾
        </button>
        {menuOpen && (
          <div className="tab-menu" role="menu">
            {MORE.filter((m) => find(m.module)).map((m) => (
              <button
                key={m.module}
                type="button"
                role="menuitemradio"
                aria-checked={module === m.module}
                disabled={blocked(m.module)}
                title={find(m.module)?.unavailable}
                onClick={() => {
                  setMenuOpen(false);
                  if (module !== m.module) onSelect(m.module);
                }}
              >
                {m.label}
              </button>
            ))}
          </div>
        )}
      </div>
    </nav>
  );
}
