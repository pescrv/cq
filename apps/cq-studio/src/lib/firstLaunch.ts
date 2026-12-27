/** The setup dialog of a browser that has never run the Studio. */
export const SETUP_STORAGE_KEY = "cq-studio.setup.v1";

/**
 * Whether to show it. Must be asked before anything else is stored: a browser with any
 * Studio setting has been here before. Until it is closed, a reload shows it again.
 */
export function isFirstLaunch(storage: Pick<Storage, "getItem" | "setItem" | "key" | "length">): boolean {
  try {
    const state = storage.getItem(SETUP_STORAGE_KEY);
    if (state !== null) return state === "pending";
    for (let i = 0; i < storage.length; i += 1) {
      if (storage.key(i)?.startsWith("cq-studio.")) return false;
    }
    storage.setItem(SETUP_STORAGE_KEY, "pending");
    return true;
  } catch {
    // Without storage it could not be remembered as closed.
    return false;
  }
}

export function closeFirstLaunch(storage: Pick<Storage, "setItem">): void {
  try {
    storage.setItem(SETUP_STORAGE_KEY, "done");
  } catch {
    /* storage full or blocked */
  }
}
