import { useEffect, useMemo, useRef, useState } from "react";
import {
  formatDiagnosticsText,
  type DiagnosticsSnapshot,
} from "../lib/sessionDiagnostics";
import { formatSimgBytes } from "../lib/simgHistory";
import { tr, type Key } from "../lib/i18n";

export interface DiagnosticsBarProps {
  snapshot: DiagnosticsSnapshot;
}

type CopyState = "idle" | "text" | "json" | "error";

async function copyText(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to execCommand fallback.
    }
  }
  if (typeof document === "undefined") return false;
  try {
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "true");
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  } catch {
    return false;
  }
}

export default function DiagnosticsBar({ snapshot }: DiagnosticsBarProps) {
  const [expanded, setExpanded] = useState(false);
  const [copyState, setCopyState] = useState<CopyState>("idle");
  const timerRef = useRef<number | null>(null);

  const reportText = useMemo(() => formatDiagnosticsText(snapshot), [snapshot]);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const flashCopyState = (state: CopyState) => {
    setCopyState(state);
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    timerRef.current = window.setTimeout(() => {
      setCopyState("idle");
      timerRef.current = null;
    }, 2000);
  };

  const handleCopyText = () => {
    void copyText(reportText).then((ok) => flashCopyState(ok ? "text" : "error"));
  };

  const handleCopyJson = () => {
    void copyText(JSON.stringify(snapshot, null, 2)).then((ok) =>
      flashCopyState(ok ? "json" : "error"),
    );
  };

  return (
    <section className="diagnostics-bar" aria-label={tr("diag.section")}>
      <div className="diagnostics-head">
        <button
          type="button"
          className="diagnostics-toggle mono"
          aria-expanded={expanded}
          onClick={() => setExpanded((open) => !open)}
        >
          <span>{expanded ? "▾" : "▸"}</span>
          <span>{tr("diag.title")}</span>
          <span className="muted">
            {snapshot.endpointUrl || "—"} · {tr(`conn.${snapshot.connection.state}` as Key)} ·{" "}
            {snapshot.connection.rttMs !== null ? `${snapshot.connection.rttMs} ms` : tr("diag.noRtt")} ·{" "}
            {snapshot.decoders.activeCount}/{snapshot.decoders.totalCount} dec · SIMG{" "}
            {snapshot.simgHistory.count} ({formatSimgBytes(snapshot.simgHistory.bytes)})
          </span>
        </button>

        <div className="diagnostics-actions">
          {copyState === "text" && <span className="mono diagnostics-feedback-ok">{tr("diag.copiedText")}</span>}
          {copyState === "json" && <span className="mono diagnostics-feedback-ok">{tr("diag.copiedJson")}</span>}
          {copyState === "error" && (
            <span className="mono text-danger">{tr("diag.copyUnavailable")}</span>
          )}
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleCopyText}
            title={tr("diag.textTitle")}
          >
            {tr("diag.copySnapshot")}
          </button>
          <button
            type="button"
            className="btn btn-xs"
            onClick={handleCopyJson}
            title={tr("diag.jsonTitle")}
          >
            {tr("diag.copyJson")}
          </button>
        </div>
      </div>

      {expanded && (
        <pre className="diagnostics-preview mono" aria-label={tr("diag.preview")}>
          {reportText}
        </pre>
      )}
    </section>
  );
}
