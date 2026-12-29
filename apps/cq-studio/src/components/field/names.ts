import type { BridgeRemoteState } from "../../bridge/types";
import { moduleLabel, tabOf } from "../../lib/activity";

/** Field names services as radio people do: ADS-B and AIS, not Planes and Ships. */
export function moduleName(module: string): string {
  if (module === "adsb") return "ADS-B";
  if (module === "ais") return "AIS";
  if (module === "aprs") return "APRS";
  if (tabOf(module) === "satellite") return "Meteor";
  return moduleLabel(module);
}

/** Where a decoder listens, or would. */
export function frequencyOf(state: BridgeRemoteState | null, module: string): number | undefined {
  const d = state?.decoders?.find((x) => x.module === module);
  return (d?.enabled ? d.frequencies?.[0] : undefined) ?? d?.defaultFrequency;
}
