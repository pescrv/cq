/** The Tauri desktop app, whose host starts `cq-sentinel`. The web build has none of it. */

export interface EngineError {
  noDevice: boolean;
  message: string;
}

export const isDesktop = (): boolean => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** `restart` stops the engine the app started before opening `device` or looking for a dongle. */
export async function startEngine(device: string | null, restart: boolean): Promise<string> {
  const { invoke } = await import("@tauri-apps/api/core");
  const status = await invoke<{ wsUrl: string }>("start_engine", { device, restart });
  return status.wsUrl;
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
