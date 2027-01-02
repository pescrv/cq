/**
 * Privacy-first download redirector for cqradio.app.
 *
 * Route: /dl/<artifact>
 * Allowlisted artifacts map to official GitHub Releases (or RELEASES_BASE_URL / R2).
 * Records ONLY aggregate counters (total + platform + UTC day) in Cloudflare KV.
 * Zero IP addresses, zero User-Agent fingerprinting, zero cookies, zero PII.
 */

interface KVNamespaceLike {
  get(key: string): Promise<string | null>;
  put(key: string, value: string): Promise<void>;
}

interface Env {
  CQ_STATS?: KVNamespaceLike;
  GITHUB_REPO?: string;
  RELEASE_VERSION?: string;
  RELEASES_BASE_URL?: string;
}

const ARTIFACT_FILES: Record<string, string> = {
  "linux-x64": "cq-sentinel-x86_64-unknown-linux-musl.tar.gz",
  "linux-arm64": "cq-sentinel-aarch64-unknown-linux-musl.tar.gz",
  "macos-arm64": "cq-sentinel-aarch64-apple-darwin.tar.gz",
  "macos-x64": "cq-sentinel-x86_64-apple-darwin.tar.gz",
  "win-x64": "cq-sentinel-x86_64-pc-windows-msvc.zip",
  "deb": "cq-sentinel_amd64.deb",
  "rpm": "cq-sentinel.x86_64.rpm",
};

interface PagesContext {
  params: { artifact?: string | string[] };
  env: Env;
  waitUntil(promise: Promise<unknown>): void;
}

async function incrementCounter(kv: KVNamespaceLike, key: string): Promise<void> {
  const current = parseInt((await kv.get(key)) ?? "0", 10);
  const next = Number.isFinite(current) && current >= 0 ? current + 1 : 1;
  await kv.put(key, String(next));
}

export async function onRequestGet(context: PagesContext): Promise<Response> {
  const raw = Array.isArray(context.params.artifact)
    ? context.params.artifact[0]
    : context.params.artifact;
  const artifact = (raw ?? "").toLowerCase();

  if (!(artifact in ARTIFACT_FILES)) {
    return new Response(
      JSON.stringify({
        error: "unknown_artifact",
        allowed: Object.keys(ARTIFACT_FILES),
      }),
      {
        status: 404,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "no-store",
        },
      },
    );
  }

  const version = (context.env.RELEASE_VERSION ?? "").trim();
  if (!version || version === "private-alpha") {
    return new Response(
      JSON.stringify({
        status: "private_alpha",
        artifact,
        message: "No public signed release is published yet.",
      }),
      {
        status: 503,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "no-store",
        },
      },
    );
  }

  const repo = (context.env.GITHUB_REPO ?? "pescrv/cq").trim();
  const base = (context.env.RELEASES_BASE_URL ?? "").trim().replace(/\/+$/, "");
  const file = ARTIFACT_FILES[artifact];
  const target = base
    ? `${base}/${encodeURIComponent(version)}/${encodeURIComponent(file)}`
    : `https://github.com/${repo}/releases/download/${encodeURIComponent(version)}/${encodeURIComponent(file)}`;

  // Non-blocking aggregate count (no IP, no UA, no cookies).
  if (context.env.CQ_STATS) {
    const day = new Date().toISOString().slice(0, 10);
    const kv = context.env.CQ_STATS;
    context.waitUntil(
      Promise.allSettled([
        incrementCounter(kv, "dl:total"),
        incrementCounter(kv, `dl:platform:${artifact}`),
        incrementCounter(kv, `dl:day:${day}`),
        incrementCounter(kv, `dl:version:${version}:${artifact}`),
      ]),
    );
  }

  return new Response(null, {
    status: 302,
    headers: {
      location: target,
      "cache-control": "no-store",
      "x-robots-tag": "noindex, nofollow, noarchive",
    },
  });
}
