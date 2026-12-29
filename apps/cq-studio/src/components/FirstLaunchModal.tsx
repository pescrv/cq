import { useState } from "react";
import { tr } from "../lib/i18n";
import type { Qth } from "../lib/qth";
import LanguageSelect from "./LanguageSelect";
import LevelSwitcher from "./LevelSwitcher";
import QthSettings from "./QthSettings";
import SettingsModal from "./SettingsModal";

interface FirstLaunchModalProps {
  open: boolean;
  defaultUrl: string;
  qth: Qth | null;
  onQthChange: (qth: Qth | null) => void;
  /** Connecting only reads the radio's state. */
  onConnect: (url: string) => void;
  onClose: () => void;
}

/** Server, language and QTH, asked once. */
export default function FirstLaunchModal(props: FirstLaunchModalProps) {
  const [url, setUrl] = useState(props.defaultUrl);
  return (
    <SettingsModal open={props.open} title="CQ Studio" closeLabel={tr("first.skip")} onClose={props.onClose} sticky>
      <form
        id="cq-first-server"
        className="settings-section"
        onSubmit={(e) => {
          e.preventDefault();
          props.onClose();
          props.onConnect(url);
        }}
      >
        <label className="first-server">
          {tr("settings.serverAddress")}
          <input className="url-input" value={url} spellCheck={false} onChange={(e) => setUrl(e.target.value)} />
        </label>
      </form>
      <LevelSwitcher />
      <LanguageSelect />
      <QthSettings qth={props.qth} onChange={props.onQthChange} />
      <button type="submit" form="cq-first-server" className="btn btn-primary">
        {tr("app.connect")}
      </button>
    </SettingsModal>
  );
}
