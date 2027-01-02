/** "Check for updates". The host (`src-tauri/src/update.rs`) does the request and the choosing. */

import type { Key } from "./i18n";

export type Update =
  | { status: "upToDate" }
  | { status: "available"; version: string; notesUrl: string; downloadUrl: string }
  | { status: "noInstaller"; version: string; notesUrl: string };

export type UpdateState =
  | { status: "idle" }
  | { status: "checking" }
  | { status: "error"; error: Key }
  | Update;

const ERRORS: Record<string, Key> = {
  network: "update.error.network",
  rateLimit: "update.error.rateLimit",
  badResponse: "update.error.badResponse",
};

/** What the host rejected with; anything unforeseen counts as an unexpected answer. */
export const updateErrorKey = (err: unknown): Key => ERRORS[String(err)] ?? "update.error.badResponse";

type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

const hostInvoke: Invoke = async (command, args) =>
  (await import("@tauri-apps/api/core")).invoke(command, args);

export async function checkUpdate(invoke: Invoke = hostInvoke): Promise<UpdateState> {
  try {
    return await invoke<Update>("check_update");
  } catch (err) {
    return { status: "error", error: updateErrorKey(err) };
  }
}

export const openReleaseUrl = (url: string): Promise<void> => hostInvoke<void>("open_release_url", { url });

/** The version of the installed package, from `package.json` by way of `tauri.conf.json`. */
export async function installedVersion(): Promise<string> {
  const { getVersion } = await import("@tauri-apps/api/app");
  return getVersion();
}
