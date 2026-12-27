/**
 * Access token for a `cq-sentinel serve` started with `CQ_SERVE_TOKEN`.
 *
 * It travels as a WebSocket subprotocol, never in the URL, and is remembered only for the
 * browser tab (`sessionStorage`), so it is not in bookmarks, diagnostics or on disk by design.
 */

export const TOKEN_STORAGE_PREFIX = "cq-studio.token.";

/** The characters `serve` accepts; `new WebSocket` would quote an illegal one in its error. */
const TOKEN_PATTERN = /^[A-Za-z0-9._~-]+$/;

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export function isValidToken(token: string): boolean {
  return TOKEN_PATTERN.test(token);
}

/** Subprotocols to offer, or `undefined` without a token. */
export function tokenProtocols(token: string | undefined): string[] | undefined {
  return token ? ["cq", `cq.token.${token}`] : undefined;
}

export function loadToken(storage: () => Store, url: string): string {
  try {
    return storage().getItem(TOKEN_STORAGE_PREFIX + url) ?? "";
  } catch {
    return "";
  }
}

export function saveToken(storage: () => Store, url: string, token: string): void {
  try {
    if (token) storage().setItem(TOKEN_STORAGE_PREFIX + url, token);
    else storage().removeItem(TOKEN_STORAGE_PREFIX + url);
  } catch {
    // Storage may be unavailable; the token is then asked for again after a reload.
  }
}
