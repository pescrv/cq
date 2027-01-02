/**
 * The Tauri desktop app, whose host can start a local `cq-sentinel` sidecar or
 * connect directly to a remote `cq-sentinel` server. The web build has none of it.
 */

import { loadSession } from "./session";
import { isValidToken, loadToken } from "./token";
import { normalizeRemoteWsUrl, validateWsUrl } from "./wsUrl";

export type DesktopTargetMode = "local" | "remote";

export const DESKTOP_MODE_STORAGE_KEY = "cq-studio.desktopMode";
export const DESKTOP_REMOTE_URL_STORAGE_KEY = "cq-studio.desktopRemoteUrl";

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export interface EngineError {
  noDevice: boolean;
  message: string;
}

export type DesktopStartupPlan =
  | { mode: "local" }
  | { mode: "remote"; url: string | null; autoConnect: boolean };

export type RemoteConnectionValidation =
  | { ok: true; url: string; token: string }
  | { ok: false; reason: "invalid_url" | "invalid_token" };

export const isDesktop = (): boolean => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** `restart` stops the engine the app started before opening `device` or looking for a dongle. */
export async function startEngine(device: string | null, restart: boolean): Promise<string> {
  const { invoke } = await import("@tauri-apps/api/core");
  const status = await invoke<{ wsUrl: string }>("start_engine", { device, restart });
  return status.wsUrl;
}

/** Stop the local engine this app started, if any. No-op when attached to an external daemon. */
export async function stopEngine(): Promise<void> {
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("stop_engine");
}

export function engineError(err: unknown): EngineError {
  if (typeof err === "object" && err !== null && "message" in err) {
    const e = err as Partial<EngineError>;
    return { noDevice: e.noDevice === true, message: String(e.message) };
  }
  return { noDevice: false, message: String(err) };
}

/** `rtl_tcp://host:port` from what was typed, port 1234 by default; `null` if it is no address. */
export function rtlTcpUri(typed: string): string | null {
  const address = typed.trim().replace(/^rtl_tcp:\/\//i, "");
  const match = /^(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9._-]+)(?::(\d{1,5}))?$/.exec(address);
  if (!match) return null;
  const port = Number(match[2] ?? 1234);
  return port > 0 && port <= 65535 ? `rtl_tcp://${match[1]}:${port}` : null;
}

/** Remembered desktop connection mode: `"local"` (default) or `"remote"`. */
export function loadDesktopMode(storage: Pick<Storage, "getItem">): DesktopTargetMode {
  try {
    return storage.getItem(DESKTOP_MODE_STORAGE_KEY) === "remote" ? "remote" : "local";
  } catch {
    return "local";
  }
}

export function saveDesktopMode(storage: Pick<Storage, "setItem">, mode: DesktopTargetMode): void {
  try {
    storage.setItem(DESKTOP_MODE_STORAGE_KEY, mode);
  } catch {
    // Storage may be unavailable; mode falls back to local on next launch.
  }
}

/** Last remote `cq-sentinel` WebSocket URL entered in desktop mode. */
export function loadRemoteUrl(storage: Pick<Storage, "getItem">): string | null {
  try {
    return validateWsUrl(storage.getItem(DESKTOP_REMOTE_URL_STORAGE_KEY) ?? "");
  } catch {
    return null;
  }
}

export function saveRemoteUrl(storage: Store, url: string | null): void {
  try {
    if (url === null) {
      storage.removeItem(DESKTOP_REMOTE_URL_STORAGE_KEY);
      return;
    }
    const valid = validateWsUrl(url);
    if (valid) storage.setItem(DESKTOP_REMOTE_URL_STORAGE_KEY, valid);
  } catch {
    // Storage may be unavailable; remote URL will need to be typed again.
  }
}

/**
 * Decide what the desktop app should do on startup without starting the local
 * sidecar when the user previously chose a remote Sentinel.
 */
export function resolveDesktopStartup(storage: Store): DesktopStartupPlan {
  if (loadDesktopMode(storage) !== "remote") {
    return { mode: "local" };
  }
  const sessionUrl = loadSession(storage);
  if (sessionUrl !== null) {
    return { mode: "remote", url: sessionUrl, autoConnect: true };
  }
  return { mode: "remote", url: loadRemoteUrl(storage), autoConnect: false };
}

/**
 * Execute the startup plan for the desktop app. Guarantees `startLocal` is never
 * invoked when `"remote"` mode is persisted.
 */
export function runDesktopStartup(deps: {
  storage: Store;
  startLocal: () => void;
  setUrl: (url: string) => void;
  connectRemote: (url: string) => void;
}): DesktopStartupPlan {
  const plan = resolveDesktopStartup(deps.storage);
  if (plan.mode === "local") {
    deps.startLocal();
    return plan;
  }
  deps.setUrl(plan.url ?? "");
  if (plan.autoConnect && plan.url) {
    deps.connectRemote(plan.url);
  }
  return plan;
}

/**
 * Normalize and validate a remote URL + optional access token (typed or stored
 * in sessionStorage for that server) without ever echoing a secret in errors.
 */
export function prepareRemoteConnection(
  rawUrl: string,
  rawToken: string,
  tokenStorage: () => Store,
): RemoteConnectionValidation {
  const url = normalizeRemoteWsUrl(rawUrl);
  if (!url) {
    return { ok: false, reason: "invalid_url" };
  }
  const token = rawToken.trim() || loadToken(tokenStorage, url);
  if (token && !isValidToken(token)) {
    return { ok: false, reason: "invalid_token" };
  }
  return { ok: true, url, token };
}
