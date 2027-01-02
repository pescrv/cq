import { useEffect, useState, type FormEvent } from "react";
import { gridToLatLon, isValidQth, latLonToGrid, type Qth } from "../lib/qth";
import { tr } from "../lib/i18n";

interface QthSettingsProps {
  qth: Qth | null;
  onChange: (qth: Qth | null) => void;
}

const parse = (lat: string, lon: string): Qth | null => {
  if (!lat.trim() || !lon.trim()) return null;
  const qth = { lat: Number(lat), lon: Number(lon) };
  return isValidQth(qth.lat, qth.lon) ? qth : null;
};

/** Station location: locator or coordinates, each filling in the other. */
export default function QthSettings({ qth, onChange }: QthSettingsProps) {
  const [lat, setLat] = useState("");
  const [lon, setLon] = useState("");
  const [grid, setGrid] = useState("");

  useEffect(() => {
    setLat(qth ? String(qth.lat) : "");
    setLon(qth ? String(qth.lon) : "");
    setGrid(qth ? latLonToGrid(qth.lat, qth.lon) : "");
  }, [qth]);

  const editCoords = (nextLat: string, nextLon: string) => {
    setLat(nextLat);
    setLon(nextLon);
    const next = parse(nextLat, nextLon);
    setGrid(next ? latLonToGrid(next.lat, next.lon) : "");
  };

  const editGrid = (value: string) => {
    setGrid(value);
    const next = gridToLatLon(value);
    if (!next) return;
    setLat(next.lat.toFixed(4));
    setLon(next.lon.toFixed(4));
  };

  const commit = (e?: FormEvent) => {
    e?.preventDefault();
    const next = parse(lat, lon);
    if (next && (next.lat !== qth?.lat || next.lon !== qth?.lon)) onChange(next);
  };

  return (
    <section className="settings-section" aria-label="QTH">
      <h3>QTH</h3>
      <form className="settings-row qth-form" onSubmit={commit} onBlur={() => commit()}>
        <label>
          {tr("qth.locator")}
          <input className="url-input" value={grid} maxLength={6} spellCheck={false} onChange={(e) => editGrid(e.target.value)} />
        </label>
        <label>
          {tr("qth.lat")}
          <input className="url-input" inputMode="decimal" value={lat} onChange={(e) => editCoords(e.target.value, lon)} />
        </label>
        <label>
          {tr("qth.lon")}
          <input className="url-input" inputMode="decimal" value={lon} onChange={(e) => editCoords(lat, e.target.value)} />
        </label>
        <button type="submit" hidden />
      </form>
      <div className="settings-row">
        <button type="button" className="btn btn-xs" disabled={!qth} onClick={() => onChange(null)}>
          {tr("qth.clear")}
        </button>
      </div>
    </section>
  );
}
