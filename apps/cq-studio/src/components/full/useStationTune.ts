import { useCallback, useMemo, useState } from "react";
import type { RefObject } from "react";
import type { CqBridgeClient } from "../../bridge/client";
import { latestOnly, tuneStation } from "../../lib/fullTune";

/** Tuning for controls that ask faster than the server answers: dial, wheel and drag. */
export function useStationTune(
  clientRef: RefObject<CqBridgeClient | null>,
  refresh: (client: CqBridgeClient) => Promise<unknown>,
  onError: (message: string | null) => void,
) {
  /** Where the dial is going while the server catches up. */
  const [pendingHz, setPendingHz] = useState<number | null>(null);

  const queue = useCallback(
    <T,>(send: (client: CqBridgeClient, value: T) => Promise<unknown>, idle: () => void) =>
      latestOnly<T>(async (value) => {
        const client = clientRef.current;
        if (!client) return;
        try {
          await send(client, value);
        } catch (err) {
          onError(err instanceof Error ? err.message : String(err));
        }
        await refresh(client);
      }, idle),
    [clientRef, refresh, onError],
  );

  const station = useMemo(() => queue<number>(tuneStation, () => setPendingHz(null)), [queue]);
  const moveVfo = useMemo(
    () => queue<{ vfo: string; offsetHz: number }>((c, v) => c.setVfoOffset(v.offsetHz, v.vfo), () => undefined),
    [queue],
  );

  const tune = useCallback(
    (hz: number) => {
      onError(null);
      setPendingHz(hz);
      station(hz);
    },
    [station, onError],
  );

  return { pendingHz, tune, moveVfo };
}
