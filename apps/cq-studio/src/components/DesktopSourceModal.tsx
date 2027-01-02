import { useState } from "react";
import { type EngineError, rtlTcpUri } from "../lib/desktop";
import { tr } from "../lib/i18n";
import SettingsModal from "./SettingsModal";

const ADDRESS_KEY = "cq-studio.rtlTcp";

interface DesktopSourceModalProps {
  problem: EngineError;
  /** `null` looks for a dongle again. */
  onStart: (device: string | null) => void;
  onClose: () => void;
}

/** The engine did not start: look again, use an `rtl_tcp` server, or ask for the simulator. */
export default function DesktopSourceModal({ problem, onStart, onClose }: DesktopSourceModalProps) {
  const [address, setAddress] = useState(() => window.localStorage.getItem(ADDRESS_KEY) ?? "");
  const uri = rtlTcpUri(address);
  return (
    <SettingsModal
      open
      sticky
      title={tr(problem.noDevice ? "desktop.noRadio" : "desktop.failed")}
      closeLabel={tr("settings.close")}
      onClose={onClose}
    >
      <p>{problem.noDevice ? tr("desktop.plugIn") : problem.message}</p>
      <button type="button" className="btn btn-primary" onClick={() => onStart(null)}>
        {tr("desktop.retry")}
      </button>
      <form
        className="settings-section"
        onSubmit={(e) => {
          e.preventDefault();
          if (!uri) return;
          window.localStorage.setItem(ADDRESS_KEY, address.trim());
          onStart(uri);
        }}
      >
        <label className="first-server">
          {tr("desktop.rtlTcp")}
          <input
            className="url-input"
            value={address}
            placeholder="192.168.1.10:1234"
            spellCheck={false}
            onChange={(e) => setAddress(e.target.value)}
          />
        </label>
        <button type="submit" className="btn" disabled={!uri}>
          {tr("app.connect")}
        </button>
      </form>
      <div className="settings-section">
        <p>{tr("desktop.simHint")}</p>
        <button type="button" className="btn" onClick={() => onStart("sim")}>
          {tr("desktop.useSim")}
        </button>
      </div>
    </SettingsModal>
  );
}
