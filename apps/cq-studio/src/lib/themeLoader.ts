/**
 * Lightweight, validated CSS URL theme loader for CQ Studio.
 *
 * Supports:
 * - `https://` stylesheet URLs (e.g., raw GitHub Gist / snippet CSS)
 * - `http://localhost` / `http://127.0.0.1` for local theme development
 * - Same-origin relative `.css` paths (`/themes/...` or `./themes/...`)
 *
 * Rejects unsafe schemes (`javascript:`, `data:`, `blob:`, `file:`, remote
 * `http://`, protocol-relative `//`), malformed URLs, and non-CSS relative paths.
 */

import type { StorageLike } from "./bookmarks";

export type { StorageLike };

export const THEME_STORAGE_KEY = "cq-studio.themeUrl.v1";
export const THEME_LINK_ELEMENT_ID = "cq-custom-theme";
export const THEME_QUERY_PARAM = "theme";

export const YAESU_THEME_URL = "./themes/yaesu.css";

export type ThemePresetId = "default" | "yaesu" | "custom";

export interface ThemePreset {
  id: ThemePresetId;
  label: string;
  url: string | null;
}

export const THEME_PRESETS: readonly ThemePreset[] = [
  { id: "default", label: "Default", url: null },
  { id: "yaesu", label: "Yaesu FT-710 / DX", url: YAESU_THEME_URL },
  { id: "custom", label: "Custom CSS URL…", url: null },
];

export interface ThemeQueryResult {
  raw: string | null;
  valid: string | null;
  invalid: boolean;
}

export type ThemeSource = "query" | "storage" | "default";

export interface ResolvedInitialTheme {
  url: string | null;
  source: ThemeSource;
  rejectedQueryUrl: string | null;
}

export interface ThemeLinkElementLike {
  id: string;
  rel: string;
  href: string;
  setAttribute(name: string, value: string): void;
  getAttribute(name: string): string | null;
  onload: ((ev?: unknown) => unknown) | null;
  onerror: ((ev?: unknown) => unknown) | null;
  remove(): void;
}

export interface ThemeHeadLike {
  appendChild(el: ThemeLinkElementLike): unknown;
}

export interface ThemeDocumentLike {
  head: ThemeHeadLike | null;
  getElementById(id: string): ThemeLinkElementLike | null;
  createElement(tagName: string): ThemeLinkElementLike;
}

export interface ApplyThemeCallbacks {
  onLoad?: (url: string) => void;
  onError?: (url: string, message: string) => void;
}

export interface ApplyThemeResult {
  ok: boolean;
  url?: string;
  error?: string;
  element?: ThemeLinkElementLike;
}

const LOOPBACK_HTTP_HOSTS = new Set(["localhost", "127.0.0.1"]);
const CONTROL_OR_SPACE_RE = /[\u0000-\u001f\u007f\s]/;
const RELATIVE_SENTINEL_ORIGIN = "https://relative.invalid";

const docLoadTokens = new WeakMap<object, number>();
let fallbackLoadToken = 0;

function nextLoadToken(doc: ThemeDocumentLike): number {
  const next = (docLoadTokens.get(doc) ?? fallbackLoadToken) + 1;
  fallbackLoadToken = next;
  docLoadTokens.set(doc, next);
  return next;
}

function isCurrentLoadToken(doc: ThemeDocumentLike, token: number): boolean {
  return docLoadTokens.get(doc) === token;
}

/**
 * Validate a candidate stylesheet URL or same-origin relative `.css` path.
 * Returns the trimmed URL string on success or `null` when unsafe/invalid.
 */
export function validateThemeUrl(raw: string): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (CONTROL_OR_SPACE_RE.test(trimmed)) return null;
  if (trimmed.startsWith("//")) return null;

  // Same-origin relative .css paths: `./themes/yaesu.css` or `/themes/yaesu.css`
  if (trimmed.startsWith("./") || trimmed.startsWith("/")) {
    if (trimmed.includes("\\")) return null;
    let parsedRel: URL;
    try {
      parsedRel = new URL(trimmed, RELATIVE_SENTINEL_ORIGIN);
    } catch {
      return null;
    }
    if (parsedRel.origin !== RELATIVE_SENTINEL_ORIGIN) return null;
    if (!parsedRel.pathname.toLowerCase().endsWith(".css")) return null;
    return trimmed;
  }

  // Absolute URLs: allow https:// anywhere, or http:// strictly on localhost / 127.0.0.1
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }

  const proto = parsed.protocol.toLowerCase();
  const host = parsed.hostname.toLowerCase();

  if (proto === "https:") {
    return host ? trimmed : null;
  }

  if (proto === "http:") {
    return LOOPBACK_HTTP_HOSTS.has(host) ? trimmed : null;
  }

  return null;
}

/**
 * Match a theme URL to a built-in preset id, or `"custom"` for external URLs.
 */
export function matchThemePreset(url: string | null): ThemePresetId {
  if (!url) return "default";
  const trimmed = url.trim();
  if (!trimmed) return "default";
  if (trimmed === YAESU_THEME_URL || trimmed === "/themes/yaesu.css") {
    return "yaesu";
  }
  return "custom";
}

/**
 * Produce a short human-readable label for a theme URL status badge.
 */
export function formatThemeDisplayName(url: string): string {
  const preset = matchThemePreset(url);
  if (preset === "yaesu") return "Yaesu FT-710 / DX";
  try {
    const parsed = url.startsWith("./") || url.startsWith("/")
      ? new URL(url, RELATIVE_SENTINEL_ORIGIN)
      : new URL(url);
    const segments = parsed.pathname.split("/").filter(Boolean);
    const last = segments[segments.length - 1];
    if (last && last.toLowerCase() !== "raw") return last;
    if (parsed.origin !== RELATIVE_SENTINEL_ORIGIN) return parsed.hostname;
  } catch {
    // Fall through to truncated string.
  }
  return url.length > 32 ? `${url.slice(0, 29)}…` : url;
}

function getDefaultStorage(): StorageLike | null {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
  } catch {
    return null;
  }
  return null;
}

/**
 * Load a previously persisted theme URL from storage, re-validating it.
 * Returns `null` when absent, invalid, or storage is restricted.
 */
export function loadStoredThemeUrl(
  storage?: StorageLike | null,
  key: string = THEME_STORAGE_KEY,
): string | null {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return null;
  try {
    const raw = target.getItem(key);
    if (!raw) return null;
    return validateThemeUrl(raw);
  } catch {
    return null;
  }
}

/**
 * Persist a validated theme URL to storage.
 * Returns `false` if the URL is invalid or storage throws/is unavailable.
 */
export function saveStoredThemeUrl(
  url: string,
  storage?: StorageLike | null,
  key: string = THEME_STORAGE_KEY,
): boolean {
  const valid = validateThemeUrl(url);
  if (!valid) return false;
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target) return false;
  try {
    target.setItem(key, valid);
    return true;
  } catch {
    return false;
  }
}

/**
 * Remove the persisted theme URL from storage.
 * Returns `true` if `removeItem` succeeded, `false` if unavailable or it threw.
 */
export function clearStoredThemeUrl(
  storage?: StorageLike | null,
  key: string = THEME_STORAGE_KEY,
): boolean {
  const target = storage !== undefined ? storage : getDefaultStorage();
  if (!target || typeof target.removeItem !== "function") return false;
  try {
    target.removeItem(key);
    return true;
  } catch {
    return false;
  }
}

/**
 * Read and validate the `?theme=<url>` query parameter from a search string.
 */
export function readThemeQueryParam(search?: string | null): ThemeQueryResult {
  const effectiveSearch =
    search !== undefined
      ? search
      : typeof window !== "undefined"
        ? window.location.search
        : null;
  if (!effectiveSearch) {
    return { raw: null, valid: null, invalid: false };
  }
  const params = new URLSearchParams(effectiveSearch);
  const raw = params.get(THEME_QUERY_PARAM);
  if (raw === null || raw.trim() === "") {
    return { raw: null, valid: null, invalid: false };
  }
  const valid = validateThemeUrl(raw);
  return {
    raw: raw.trim(),
    valid,
    invalid: valid === null,
  };
}

/**
 * Resolve the initial theme URL with priority:
 * 1. Valid `?theme=<url>` query param (overrides stored theme)
 * 2. Valid stored theme URL from `localStorage`
 * 3. Default built-in Studio theme (`null`)
 */
export function resolveInitialTheme(opts?: {
  search?: string | null;
  storage?: StorageLike | null;
  key?: string;
}): ResolvedInitialTheme {
  const query = readThemeQueryParam(opts?.search);
  if (query.valid) {
    return { url: query.valid, source: "query", rejectedQueryUrl: null };
  }
  const stored = loadStoredThemeUrl(opts?.storage, opts?.key);
  if (stored) {
    return {
      url: stored,
      source: "storage",
      rejectedQueryUrl: query.invalid ? query.raw : null,
    };
  }
  return {
    url: null,
    source: "default",
    rejectedQueryUrl: query.invalid ? query.raw : null,
  };
}

function getDefaultDocument(): ThemeDocumentLike | null {
  if (typeof document === "undefined") return null;
  return document as unknown as ThemeDocumentLike;
}

/**
 * Inject or update the single `<link id="cq-custom-theme" rel="stylesheet">` tag.
 *
 * Invalid URLs fail cleanly without mutating the DOM. Broken stylesheet URLs
 * trigger `onError` and remove the failed `<link>` so the default UI remains intact.
 */
export function applyThemeLink(
  rawUrl: string,
  callbacks?: ApplyThemeCallbacks,
  doc?: ThemeDocumentLike | null,
): ApplyThemeResult {
  const validUrl = validateThemeUrl(rawUrl);
  if (!validUrl) {
    return {
      ok: false,
      error:
        "Invalid theme URL. Use https://, http://localhost / http://127.0.0.1, or a relative .css path (./themes/... or /themes/...).",
    };
  }

  const targetDoc = doc !== undefined ? doc : getDefaultDocument();
  if (!targetDoc || !targetDoc.head) {
    return {
      ok: false,
      error: "Document head is unavailable.",
    };
  }

  const token = nextLoadToken(targetDoc);
  const existing = targetDoc.getElementById(THEME_LINK_ELEMENT_ID);

  if (
    existing &&
    existing.getAttribute("data-cq-theme-url") === validUrl &&
    existing.getAttribute("data-cq-theme-state") === "loaded"
  ) {
    callbacks?.onLoad?.(validUrl);
    return { ok: true, url: validUrl, element: existing };
  }

  const link = existing ?? targetDoc.createElement("link");
  link.id = THEME_LINK_ELEMENT_ID;
  link.rel = "stylesheet";
  link.setAttribute("data-cq-theme-url", validUrl);
  link.setAttribute("data-cq-theme-state", "loading");

  link.onload = () => {
    if (!isCurrentLoadToken(targetDoc, token)) return;
    link.setAttribute("data-cq-theme-state", "loaded");
    callbacks?.onLoad?.(validUrl);
  };

  link.onerror = () => {
    if (!isCurrentLoadToken(targetDoc, token)) return;
    link.setAttribute("data-cq-theme-state", "error");
    link.remove();
    callbacks?.onError?.(
      validUrl,
      `Failed to load stylesheet from "${validUrl}". Default UI preserved.`,
    );
  };

  link.href = validUrl;

  if (!existing) {
    targetDoc.head.appendChild(link);
  }

  return { ok: true, url: validUrl, element: link };
}

/**
 * Remove the custom theme `<link>` element (restoring the built-in default look)
 * and invalidate any in-flight load callbacks.
 */
export function removeThemeLink(doc?: ThemeDocumentLike | null): boolean {
  const targetDoc = doc !== undefined ? doc : getDefaultDocument();
  if (!targetDoc) return false;
  nextLoadToken(targetDoc);
  const existing = targetDoc.getElementById(THEME_LINK_ELEMENT_ID);
  if (!existing) return false;
  existing.remove();
  return true;
}
