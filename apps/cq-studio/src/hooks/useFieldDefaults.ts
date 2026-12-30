import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { CqBridgeClient } from "../bridge/client";
import { applyColorMode, loadColorMode } from "../lib/colorMode";
import { FULL_LINK, THIN_LINK, isThinLink, loadPriorLink, savePriorLink, type SpectrumLink } from "../lib/field";
import { THEME_LINK_ELEMENT_ID } from "../lib/themeLoader";

interface FieldDefaults {
  field: boolean;
  connected: boolean;
  clientRef: RefObject<CqBridgeClient | null>;
  urlRef: RefObject<string>;
  onThin: (thin: boolean) => void;
  onError: (message: string) => void;
}

/**
 * Field requests low bandwidth from the server unless the user turns it off there,
 * while respecting the user's saved color mode and custom theme so light mode stays
 * available outdoors. Leaving Field restores the prior spectrum settings.
 */
export function useFieldDefaults({ field, connected, clientRef, urlRef, onThin, onError }: FieldDefaults) {
  const [fieldThin, setFieldThin] = useState(true);
  /** Requests go one at a time: a quick level flip must not overtake itself. */
  const queue = useRef<Promise<void>>(Promise.resolve());

  useLayoutEffect(() => {
    // Respect the user's saved color mode and custom theme on mobile/tablet so
    // high-contrast light mode stays available outdoors.
    applyColorMode(loadColorMode());
    const theme = document.getElementById(THEME_LINK_ELEMENT_ID) as HTMLLinkElement | null;
    if (theme) theme.media = "";
  }, [field]);

  useEffect(() => {
    const client = clientRef.current;
    const url = urlRef.current;
    if (!connected || !client || url === null) return;
    queue.current = queue.current.then(async () => {
      try {
        const storage = window.sessionStorage;
        let prior = loadPriorLink(storage, url);
        if (field) {
          // Without a change the server answers with what it is sending now.
          if (!prior) savePriorLink(storage, url, (await client.configureFrontend({})) as SpectrumLink);
          await client.configureFrontend(fieldThin ? THIN_LINK : FULL_LINK);
          onThin(fieldThin);
        } else if (prior) {
          prior = { fftSize: prior.fftSize, fftRate: prior.fftRate };
          await client.configureFrontend(prior);
          savePriorLink(storage, url, null);
          onThin(isThinLink(prior));
        }
      } catch (err) {
        onError(err instanceof Error ? err.message : String(err));
      }
    });
    // The callbacks are stable in effect; only these change what is asked for.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [field, connected, fieldThin]);

  return { setFieldThin };
}
