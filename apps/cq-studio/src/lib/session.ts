/** The server Studio is connected to, so that a reload reconnects to it. */

import { validateWsUrl } from "./wsUrl";

export const SESSION_STORAGE_KEY = "cq-studio.session";

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

/** URL to reconnect to, or `null` if the page was not connected (or was disconnected by hand). */
export function loadSession(storage: Store): string | null {
  try {
    return validateWsUrl(storage.getItem(SESSION_STORAGE_KEY) ?? "");
  } catch {
    return null;
  }
}

export function saveSession(storage: Store, url: string | null): void {
  try {
    if (url === null) storage.removeItem(SESSION_STORAGE_KEY);
    else storage.setItem(SESSION_STORAGE_KEY, url);
  } catch {
    // Storage may be unavailable; the reload then starts disconnected.
  }
}
