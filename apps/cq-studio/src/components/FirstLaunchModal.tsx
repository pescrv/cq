import { useState } from "react";
import type { DesktopTargetMode } from "../lib/desktop";
import { tr } from "../lib/i18n";
import LanguageSelect from "./LanguageSelect";
import LevelSwitcher from "./LevelSwitcher";
import SettingsModal from "./SettingsModal";

interface FirstLaunchModalProps {
  open: boolean;
  defaultUrl: string;
  /** Connecting only reads the radio's state. */
  onConnect: (url: string, token?: string) => void;
  onClose: () => void;
  /** The desktop app can run its own local engine or connect to a remote Sentinel. */
  desktop: boolean;
  desktopMode?: DesktopTargetMode;
  onDesktopModeChange?: (mode: DesktopTargetMode) => void;
}

export interface FirstLaunchServerSectionProps {
  desktop: boolean;
  mode: DesktopTargetMode;
  url: string;
  token: string;
  onModeChange: (mode: DesktopTargetMode) => void;
  onUrlChange: (url: string) => void;
  onTokenChange: (token: string) => void;
  onSubmit: () => void;
}

/** Server selection block inside `FirstLaunchModal` (local engine vs remote Sentinel on desktop). */
export function FirstLaunchServerSection({
  desktop,
  mode,
  url,
  token,
  onModeChange,
  onUrlChange,
  onTokenChange,
  onSubmit,
}: FirstLaunchServerSectionProps) {
  const showRemoteForm = !desktop || mode === "remote";
  return (
    <>
      {desktop && (
        <div className="settings-section">
          <div className="desktop-mode-toggle" role="group" aria-label={tr("desktop.connectionMode")}>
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
          {mode === "local" && <p className="muted desktop-mode-hint">{tr("desktop.localHint")}</p>}
        </div>
      )}
      {showRemoteForm && (
        <form
          id="cq-first-server"
          className="settings-section"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit();
          }}
        >
          <label className="first-server">
            {tr("settings.serverAddress")}
            <input
              className="url-input"
              value={url}
              placeholder={desktop ? tr("desktop.remotePlaceholder") : undefined}
              spellCheck={false}
              onChange={(e) => onUrlChange(e.target.value)}
            />
          </label>
          {desktop && (
            <label className="first-server">
              {tr("app.accessToken")}
              <input
                className="url-input"
                type="password"
                value={token}
                placeholder="Token"
                autoComplete="off"
                onChange={(e) => onTokenChange(e.target.value)}
              />
            </label>
          )}
        </form>
      )}
    </>
  );
}

/** Server and language, asked once. */
export default function FirstLaunchModal(props: FirstLaunchModalProps) {
  const [url, setUrl] = useState(props.defaultUrl);
  const [token, setToken] = useState("");
  const mode: DesktopTargetMode = props.desktop ? (props.desktopMode ?? "local") : "remote";

  const handleMode = (next: DesktopTargetMode) => {
    props.onDesktopModeChange?.(next);
    if (next === "remote" && url === "ws://127.0.0.1:5259") {
      setUrl("");
    }
  };

  return (
    <SettingsModal open={props.open} title="CQ Studio" closeLabel={tr("first.skip")} onClose={props.onClose} sticky>
      <FirstLaunchServerSection
        desktop={props.desktop}
        mode={mode}
        url={url}
        token={token}
        onModeChange={handleMode}
        onUrlChange={setUrl}
        onTokenChange={setToken}
        onSubmit={() => {
          props.onClose();
          props.onConnect(url, token);
        }}
      />
      <LevelSwitcher />
      <LanguageSelect />
      {props.desktop && mode === "local" ? (
        <button type="button" className="btn btn-primary" onClick={props.onClose}>
          {tr("first.continue")}
        </button>
      ) : (
        <button
          type="submit"
          form="cq-first-server"
          className="btn btn-primary"
          disabled={props.desktop && mode === "remote" && !url.trim()}
        >
          {tr("app.connect")}
        </button>
      )}
    </SettingsModal>
  );
}
