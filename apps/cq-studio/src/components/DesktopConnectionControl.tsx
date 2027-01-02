import type { DesktopTargetMode } from "../lib/desktop";
import { tr } from "../lib/i18n";

export interface DesktopConnectionControlProps {
  mode: DesktopTargetMode;
  onModeChange: (mode: DesktopTargetMode) => void;
  wsUrl: string;
  onWsUrlChange: (url: string) => void;
  token: string;
  onTokenChange: (token: string) => void;
  offline: boolean;
  engineStarting: boolean;
  urlLabel: string;
  /** Compact inline layout for the Full-level topbar. */
  compact?: boolean;
  /** Rendered inside Settings, where mode switching stays available while connected. */
  inSettings?: boolean;
  onStartLocal: () => void;
  onConnectRemote: () => void;
}

/**
 * Desktop-only connection control allowing the user to pick between the bundled
 * local `cq-sentinel` engine and a remote `cq-sentinel` server (URL + optional token).
 */
export default function DesktopConnectionControl({
  mode,
  onModeChange,
  wsUrl,
  onWsUrlChange,
  token,
  onTokenChange,
  offline,
  engineStarting,
  urlLabel,
  compact = false,
  inSettings = false,
  onStartLocal,
  onConnectRemote,
}: DesktopConnectionControlProps) {
  return (
    <div className={`desktop-conn${compact ? " desktop-conn-compact" : ""}`}>
      {(offline || inSettings) && (
        <div
          className="desktop-mode-toggle"
          role="group"
          aria-label={tr("desktop.connectionMode")}
        >
          <button
            type="button"
            className={`desktop-mode-btn${mode === "local" ? " desktop-mode-btn-active" : ""}`}
            aria-pressed={mode === "local"}
            onClick={() => onModeChange("local")}
          >
            {tr("desktop.modeLocal")}
          </button>
          <button
            type="button"
            className={`desktop-mode-btn${mode === "remote" ? " desktop-mode-btn-active" : ""}`}
            aria-pressed={mode === "remote"}
            onClick={() => onModeChange("remote")}
          >
            {tr("desktop.modeRemote")}
          </button>
        </div>
      )}

      {mode === "local" ? (
        offline ? (
          <div className="desktop-local-actions">
            {!compact && <p className="muted desktop-mode-hint">{tr("desktop.localHint")}</p>}
            <button
              type="button"
              className="btn btn-primary"
              disabled={engineStarting}
              onClick={onStartLocal}
            >
              {tr(engineStarting ? "desktop.starting" : "desktop.detect")}
            </button>
          </div>
        ) : (
          inSettings && (
            <div className="desktop-local-status">
              <span className="muted">{tr("desktop.connectedLocal")}</span>
              {wsUrl && <span className="mono muted">{wsUrl}</span>}
            </div>
          )
        )
      ) : (
        <div className="desktop-remote-panel">
          {!compact && offline && <p className="muted desktop-mode-hint">{tr("desktop.remoteHint")}</p>}
          <form
            className="conn-form"
            onSubmit={(e) => {
              e.preventDefault();
              onConnectRemote();
            }}
          >
            <input
              className="url-input"
              type="text"
              value={wsUrl}
              placeholder={tr("desktop.remotePlaceholder")}
              onChange={(e) => onWsUrlChange(e.target.value)}
              aria-label={urlLabel}
              spellCheck={false}
              disabled={!offline}
            />
            {offline && (
              <input
                className="url-input token-input"
                type="password"
                value={token}
                onChange={(e) => onTokenChange(e.target.value)}
                placeholder="Token"
                aria-label={tr("app.accessToken")}
                autoComplete="off"
              />
            )}
            {offline && (
              <button type="submit" className="btn btn-primary">
                {tr("app.connect")}
              </button>
            )}
          </form>
        </div>
      )}
    </div>
  );
}
