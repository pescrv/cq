import { useState } from "react";
import plans from "virtual:bandplans";
import type { DemodMode } from "../../bridge/types";
import { DEFAULT_BANDPLAN_ID, allBands, bandContains, bandTarget, chipLabel } from "../../lib/bandplan";
import { tr } from "../../lib/i18n";
import FullSpectrum, { type FullSpectrumProps } from "./FullSpectrum";

const STORAGE_KEY = "cq-studio.fullLayout.v1";

export interface FullLayout {
  bandplan: string;
  peak: boolean;
  phosphor: boolean;
}

function loadLayout(): FullLayout {
  const layout: FullLayout = { bandplan: DEFAULT_BANDPLAN_ID, peak: false, phosphor: false };
  try {
    const stored = JSON.parse(window.localStorage.getItem(STORAGE_KEY) ?? "{}") as Partial<FullLayout>;
    if (typeof stored.bandplan === "string") layout.bandplan = stored.bandplan;
    layout.peak = stored.peak === true;
    layout.phosphor = stored.phosphor === true;
  } catch {
    // Restricted storage or a damaged value.
  }
  return layout;
}

type FullRadioProps = Omit<FullSpectrumProps, "plan" | "layout" | "onLayout"> & {
  onBand: (freqHz: number, mode: DemodMode | null) => void;
  /** Frequency of the selected VFO. */
  stationHz: number | undefined;
};

/** The Radio workspace of the Full level: band strip over the spectrum. */
export default function FullRadio({ onBand, stationHz, ...spectrum }: FullRadioProps) {
  const [layout, setLayout] = useState(loadLayout);
  const update = (patch: Partial<FullLayout>) =>
    setLayout((prev) => {
      const next = { ...prev, ...patch };
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
        // The choice lasts until reload.
      }
      return next;
    });
  const plan = plans.find((p) => p.id === layout.bandplan) ?? plans.find((p) => p.id === DEFAULT_BANDPLAN_ID) ?? plans[0];
  const connected = spectrum.connectionState === "connected";

  return (
    <>
      <nav className="band-strip" aria-label={tr("full.bandplan")}>
        <select
          className="select-mono spectrum-select"
          aria-label={tr("full.bandplan")}
          title={plan.name}
          value={plan.id}
          onChange={(e) => update({ bandplan: e.target.value })}
        >
          {plans.map((p) => (
            <option key={p.id} value={p.id}>
              {p.id.replace(/^itu-(r\d)-/, "ITU-$1 ").toUpperCase()}
            </option>
          ))}
        </select>
        {allBands(plan).map((band) => {
          const active = stationHz !== undefined && bandContains(band, stationHz);
          return (
            <button
              key={band.name}
              type="button"
              className="band-chip mono"
              aria-pressed={active}
              title={band.name}
              disabled={!connected}
              onClick={() => {
                const target = bandTarget(band);
                onBand(target.freqHz, target.mode);
              }}
            >
              {chipLabel(band)}
            </button>
          );
        })}
      </nav>
      <FullSpectrum {...spectrum} plan={plan} layout={layout} onLayout={update} />
    </>
  );
}
