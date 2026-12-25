/**
 * Optional password gate middleware for Cloudflare Pages.
 *
 * DISABLED by default: when SITE_GATE_PASSWORD is unset/empty, every request passes straight through.
 * Recommended primary protection is Cloudflare Access (Zero Trust, free up to 50 users, email OTP).
 * Use SITE_GATE_PASSWORD only as a lightweight fallback before public launch.
 *
 * Set via Cloudflare Pages secret (never commit a real password):
 *   npx wrangler pages secret put SITE_GATE_PASSWORD
 */

interface Env {
  SITE_GATE_PASSWORD?: string;
  SITE_GATE_USER?: string;
}

interface PagesMiddlewareContext {
  request: Request;
  env: Env;
  next(): Promise<Response>;
}

async function sha256Equal(a: string, b: string): Promise<boolean> {
  const enc = new TextEncoder();
  const [ha, hb] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(a)),
    crypto.subtle.digest("SHA-256", enc.encode(b)),
  ]);
  const ba = new Uint8Array(ha);
  const bb = new Uint8Array(hb);
  if (ba.length !== bb.length) return false;
  let diff = 0;
  for (let i = 0; i < ba.length; i++) {
    diff |= ba[i] ^ bb[i];
  }
  return diff === 0;
}

export async function onRequest(context: PagesMiddlewareContext): Promise<Response> {
  const expectedPassword = (context.env.SITE_GATE_PASSWORD ?? "").trim();
  if (!expectedPassword) {
    return context.next();
  }

  // Always allow robots.txt so crawlers see Disallow: / without prompting.
  const url = new URL(context.request.url);
  if (url.pathname === "/robots.txt") {
    return context.next();
  }

  const expectedUser = (context.env.SITE_GATE_USER ?? "cq").trim();
  const header = context.request.headers.get("authorization") ?? "";
  if (header.startsWith("Basic ")) {
    try {
      const decoded = atob(header.slice(6));
      const sep = decoded.indexOf(":");
      if (sep !== -1) {
        const user = decoded.slice(0, sep);
        const pass = decoded.slice(sep + 1);
        const [userOk, passOk] = await Promise.all([
          sha256Equal(user, expectedUser),
          sha256Equal(pass, expectedPassword),
        ]);
        if (userOk && passOk) {
          return context.next();
        }
      }
    } catch {
      // Fall through to 401.
    }
  }

  return new Response("Private Alpha — authentication required.", {
    status: 401,
    headers: {
      "www-authenticate": 'Basic realm="cqradio.app Private Alpha", charset="UTF-8"',
      "x-robots-tag": "noindex, nofollow, noarchive",
      "cache-control": "no-store",
    },
  });
}
