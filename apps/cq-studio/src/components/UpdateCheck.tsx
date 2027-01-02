import { useEffect, useState } from "react";
import { isDesktop } from "../lib/desktop";
import { tr } from "../lib/i18n";
import { checkUpdate, installedVersion, openReleaseUrl, type UpdateState } from "../lib/update";

/** Settings section of the desktop app. Checks only when asked to. */
export default function UpdateCheck() {
  const desktop = isDesktop();
  const [version, setVersion] = useState("");
  const [state, setState] = useState<UpdateState>({ status: "idle" });
  const [openFailed, setOpenFailed] = useState(false);

  useEffect(() => {
    if (desktop) installedVersion().then(setVersion, () => setVersion("?"));
  }, [desktop]);

  if (!desktop) return null;

  const check = async () => {
    setOpenFailed(false);
    setState({ status: "checking" });
    setState(await checkUpdate());
  };
  const open = (url: string) => {
    setOpenFailed(false);
    openReleaseUrl(url).catch(() => setOpenFailed(true));
  };

  return (
    <section className="settings-section" aria-label={tr("update.title")}>
      <h3>{tr("update.title")}</h3>
      <p className="mono">{tr("update.installed", { version })}</p>
      <div className="settings-row">
        <button type="button" className="btn btn-xs" disabled={state.status === "checking"} onClick={check}>
          {tr(state.status === "error" ? "update.retry" : "update.check")}
        </button>
      </div>
      <div role="status">
        {state.status === "checking" && <p>{tr("update.checking")}</p>}
        {state.status === "upToDate" && <p>{tr("update.upToDate")}</p>}
        {state.status === "error" && <p>{tr(state.error)}</p>}
        {(state.status === "available" || state.status === "noInstaller") && (
          <>
            <p>
              {tr(state.status === "available" ? "update.available" : "update.noInstaller", {
                version: state.version,
              })}
            </p>
            <div className="settings-row">
              <button type="button" className="btn btn-xs" onClick={() => open(state.notesUrl)}>
                {tr("update.notes")}
              </button>
              {state.status === "available" && (
                <button type="button" className="btn btn-xs btn-primary" onClick={() => open(state.downloadUrl)}>
                  {tr("update.download")}
                </button>
              )}
            </div>
          </>
        )}
        {openFailed && <p>{tr("update.error.open")}</p>}
      </div>
    </section>
  );
}
