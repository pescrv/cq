/**
 * WebSocket URL resolution and validation for CQ Studio.
 *
 * Ensures standalone root hosting, Homelab Hub subpaths (e.g.
 * `https://hub.pabloescriva.com/cq-studio/`), and Tauri v2 desktop shells all
 * resolve to a reachable WebSocket endpoint without hardcoding unreachable
 * LAN IPs or triggering mixed-content blocks on HTTPS origins.
 */

export const LOCAL_DEFAULT_WS_URL = "ws://127.0.0.1:5259";
export const DEFAULT_SENTINEL_WS_PORT = 5259;

export interface LocationLike {
  protocol: string;
  host: string;
  hostname: string;
  pathname: string;
  search?: string;
}

const LOCAL_HOSTNAMES = new Set(["localhost", "127.0.0.1", "::1", "[::1]", "tauri.localhost", ""]);

/**
 * Validate that `raw` is a syntactically valid `ws://` or `wss://` URL.
 * Returns the trimmed normalized URL on success or `null` if invalid.
 */
export function validateWsUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") {
    return null;
  }
  if (!parsed.host) {
    return null;
  }
  return trimmed;
}

/**
 * Normalize a remote `cq-sentinel` WebSocket address typed by a user.
 *
 * Accepts full `ws://` / `wss://` URLs as-is (via `validateWsUrl`), and also
 * shorthand `host`, `host:port`, `[ipv6]`, or `[ipv6]:port` (defaulting to
 * `ws://` and port `5259`). Explicit non-WebSocket schemes (`http://`,
 * `https://`, `javascript:`, etc.) and invalid ports are rejected.
 */
export function normalizeRemoteWsUrl(
  raw: string,
  defaultPort: number = DEFAULT_SENTINEL_WS_PORT,
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.includes("://")) {
    return validateWsUrl(trimmed);
  }
  const match =
    /^(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?)(?::(\d{1,5}))?(\/[^\s]*)?$/.exec(
      trimmed,
    );
  if (!match) return null;
  const host = match[1];
  const portText = match[2];
  const path = match[3] ?? "";
  if (!host || host.includes("..")) return null;
  if (portText !== undefined) {
    const port = Number(portText);
    if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
    return validateWsUrl(`ws://${host}:${port}${path}`);
  }
  return validateWsUrl(path ? `ws://${host}${path}` : `ws://${host}:${defaultPort}`);
}

/**
 * Normalize a pathname to a base directory prefix (no trailing slash, no `index.html`).
 * Examples:
 * - `"/"` -> `""`
 * - `"/index.html"` -> `""`
 * - `"/cq-studio/"` -> `"/cq-studio"`
 * - `"/cq-studio/index.html"` -> `"/cq-studio"`
 * - `"/cq-studio"` -> `"/cq-studio"`
 */
function normalizeBasePath(pathname: string): string {
  const clean = pathname.split("?")[0]?.split("#")[0] ?? "/";
  const withoutFile = clean.replace(/\/[^/]*\.[^/]+$/, "");
  const trimmed = withoutFile.replace(/\/+$/, "");
  return trimmed === "/" ? "" : trimmed;
}

/**
 * Resolve the default `cq-sentinel` WebSocket bridge URL.
 *
 * Resolution priority:
 * 1. Valid `?ws=ws://...` or `?ws=wss://...` query parameter in `loc.search`.
 * 2. When served over `http:` / `https:` from a non-loopback host, auto-match
 *    scheme (`https:` -> `wss:`, `http:` -> `ws:`), host, and base path + `/ws`.
 * 3. Otherwise (localhost dev, Tauri v2, `file://`, SSR/tests), return
 *    `ws://127.0.0.1:5259`.
 */
export function resolveDefaultWsUrl(loc?: LocationLike | null): string {
  const effectiveLoc =
    loc !== undefined ? loc : typeof window !== "undefined" ? window.location : null;
  if (!effectiveLoc) {
    return LOCAL_DEFAULT_WS_URL;
  }

  if (effectiveLoc.search) {
    const params = new URLSearchParams(effectiveLoc.search);
    const override = params.get("ws");
    if (override) {
      const valid = validateWsUrl(override);
      if (valid) return valid;
    }
  }

  const proto = effectiveLoc.protocol.toLowerCase();
  const hostname = effectiveLoc.hostname.toLowerCase();
  if ((proto === "https:" || proto === "http:") && !LOCAL_HOSTNAMES.has(hostname) && effectiveLoc.host) {
    const wsProto = proto === "https:" ? "wss:" : "ws:";
    const basePath = normalizeBasePath(effectiveLoc.pathname || "/");
    return `${wsProto}//${effectiveLoc.host}${basePath}/ws`;
  }

  return LOCAL_DEFAULT_WS_URL;
}

export type WsEndpointPresetId = "local" | "origin" | "custom";

export interface WsEndpointPreset {
  id: WsEndpointPresetId;
  label: string;
  url: string | null;
}

/**
 * Derive the same-origin `/ws` WebSocket URL for any `http:` / `https:` page,
 * or return `null` when running in non-HTTP contexts (e.g. `file://`, `tauri:`).
 */
export function resolveOriginWsUrl(loc?: LocationLike | null): string | null {
  const effectiveLoc =
    loc !== undefined ? loc : typeof window !== "undefined" ? window.location : null;
  if (!effectiveLoc) return null;
  const proto = effectiveLoc.protocol.toLowerCase();
  const hostname = effectiveLoc.hostname.toLowerCase();
  if (
    (proto !== "https:" && proto !== "http:") ||
    !effectiveLoc.host ||
    hostname === "tauri.localhost"
  ) {
    return null;
  }
  const wsProto = proto === "https:" ? "wss:" : "ws:";
  const basePath = normalizeBasePath(effectiveLoc.pathname || "/");
  return `${wsProto}//${effectiveLoc.host}${basePath}/ws`;
}

/**
 * Return quick WebSocket endpoint presets for the CQ Studio connection bar.
 */
export function getWsEndpointPresets(loc?: LocationLike | null): WsEndpointPreset[] {
  const presets: WsEndpointPreset[] = [
    {
      id: "local",
      label: "Local Sidecar (127.0.0.1:5259)",
      url: LOCAL_DEFAULT_WS_URL,
    },
  ];
  const originUrl = resolveOriginWsUrl(loc);
  if (originUrl && originUrl !== LOCAL_DEFAULT_WS_URL) {
    presets.push({
      id: "origin",
      label: "Current Origin /ws",
      url: originUrl,
    });
  }
  presets.push({
    id: "custom",
    label: "Custom ws://...",
    url: null,
  });
  return presets;
}

/**
 * Identify which endpoint preset matches the given URL, falling back to `"custom"`.
 */
export function matchWsEndpointPreset(
  url: string,
  presets: readonly WsEndpointPreset[],
): WsEndpointPresetId {
  const normalized = validateWsUrl(url) ?? url.trim();
  for (const preset of presets) {
    if (preset.url !== null && normalized === preset.url) {
      return preset.id;
    }
  }
  return "custom";
}
