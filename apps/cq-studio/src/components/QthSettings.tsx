import { latLonToGrid, type Station } from "../lib/qth";
import { tr } from "../lib/i18n";

/** Where a desktop app's server looks for its `sentinel.toml`. */
const CONFIG_PATHS = [
  ["macOS", "~/Library/Application Support/dev.cqradio.studio/sentinel.toml"],
  ["Linux", "~/.config/dev.cqradio.studio/sentinel.toml"],
  ["Windows", "%APPDATA%\\dev.cqradio.studio\\sentinel.toml"],
];

/** The server's station location, read only, or how to configure it. */
export default function QthSettings({ station }: { station: Station }) {
  const { status, qth } = station;
  return (
    <section className="settings-section qth-readout" aria-label="QTH">
      <h3>QTH</h3>
      {qth ? (
        <>
          <span className="mono">{`${latLonToGrid(qth.lat, qth.lon)} · ${qth.lat.toFixed(4)}°, ${qth.lon.toFixed(4)}°`}</span>
          <span className="muted">{tr("qth.fromServer")}</span>
        </>
      ) : (
        <p role="status">{tr(`qth.${status}`)}</p>
      )}
      {status === "unset" && (
        <>
          <p>{tr("qth.howServe")}</p>
          <code>cq-sentinel serve --lat 40.0 --lon -3.0</code>
          <p>{tr("qth.howApp")}</p>
          <code>latitude = 40.0</code>
          <code>longitude = -3.0</code>
          {CONFIG_PATHS.map(([os, path]) => (
            <span key={os} className="muted">
              {os}: <code>{path}</code>
            </span>
          ))}
        </>
      )}
    </section>
  );
}
