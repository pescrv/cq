import { useEffect, useState, type FormEvent } from "react";
import { gridToLatLon, isValidQth, latLonToGrid, type Qth } from "../lib/qth";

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
  const [error, setError] = useState("");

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
    if (next && (next.lat !== qth?.lat || next.lon !== qth?.lon)) {
      setError("");
      onChange(next);
    }
  };

  const locate = () => {
    setError("");
    if (!window.isSecureContext) return setError("Needs HTTPS or localhost");
    if (!navigator.geolocation) return setError("Location not available");
    navigator.geolocation.getCurrentPosition(
      ({ coords }) =>
        onChange({ lat: Number(coords.latitude.toFixed(5)), lon: Number(coords.longitude.toFixed(5)) }),
      (err) => setError(err.code === err.PERMISSION_DENIED ? "Location denied" : "Location unavailable"),
      { timeout: 10_000 },
    );
  };

  return (
    <section className="settings-section" aria-label="QTH">
      <h3>QTH</h3>
      <form className="settings-row qth-form" onSubmit={commit} onBlur={() => commit()}>
        <label>
          Locator
          <input className="url-input" value={grid} maxLength={6} spellCheck={false} onChange={(e) => editGrid(e.target.value)} />
        </label>
        <label>
          Lat
          <input className="url-input" inputMode="decimal" value={lat} onChange={(e) => editCoords(e.target.value, lon)} />
        </label>
        <label>
          Lon
          <input className="url-input" inputMode="decimal" value={lon} onChange={(e) => editCoords(lat, e.target.value)} />
        </label>
        <button type="submit" hidden />
      </form>
      <div className="settings-row">
        <button type="button" className="btn btn-xs" onClick={locate}>
          Use browser location
        </button>
        <button
          type="button"
          className="btn btn-xs"
          disabled={!qth}
          onClick={() => {
            setError("");
            onChange(null);
          }}
        >
          Clear
        </button>
        {error && (
          <span className="text-danger" role="alert">
            {error}
          </span>
        )}
      </div>
    </section>
  );
}
