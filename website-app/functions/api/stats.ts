/**
 * Read-only aggregate download metrics endpoint for cqradio.app.
 *
 * Route: /api/stats
 * Combines:
 *   1. Aggregate KV redirect counts (if CQ_STATS KV binding is attached).
 *   2. Real `download_count` from GitHub Releases API (source of truth, edge-cached 5 min).
 *
 * Returns honest empty/private_alpha fields when no public release exists yet.
 * Zero cookies, zero IP logging, zero PII.
 */

interface KVNamespaceLike {
  get(key: string): Promise<string | null>;
}

interface Env {
  CQ_STATS?: KVNamespaceLike;
  GITHUB_REPO?: string;
  RELEASE_VERSION?: string;
}

interface PagesContext {
  env: Env;
}

interface GitHubAsset {
  name?: string;
  download_count?: number;
}

interface GitHubRelease {
  tag_name?: string;
  published_at?: string;
  assets?: GitHubAsset[];
}

const PLATFORMS = [
  "linux-x64",
  "linux-arm64",
  "macos-arm64",
  "macos-x64",
  "win-x64",
  "deb",
  "rpm",
];

export async function onRequestGet(context: PagesContext): Promise<Response> {
  const repo = (context.env.GITHUB_REPO ?? "pescrv/cq").trim();
  const version = (context.env.RELEASE_VERSION ?? "private-alpha").trim();
  const isPrivateAlpha = !version || version === "private-alpha";

  const redirects: { bound: boolean; total: number; by_platform: Record<string, number> } = {
    bound: Boolean(context.env.CQ_STATS),
    total: 0,
    by_platform: {},
  };

  if (context.env.CQ_STATS) {
    const kv = context.env.CQ_STATS;
    const totalRaw = await kv.get("dl:total");
    redirects.total = parseInt(totalRaw ?? "0", 10) || 0;
    const entries = await Promise.all(
      PLATFORMS.map(async (p) => {
        const val = parseInt((await kv.get(`dl:platform:${p}`)) ?? "0", 10) || 0;
        return [p, val] as const;
      }),
    );
    for (const [p, v] of entries) {
      redirects.by_platform[p] = v;
    }
  }

  let github: {
    available: boolean;
    tag: string | null;
    published_at: string | null;
    total_downloads: number;
    assets: Record<string, number>;
  } = {
    available: false,
    tag: null,
    published_at: null,
    total_downloads: 0,
    assets: {},
  };

  if (!isPrivateAlpha) {
    try {
      const apiUrl = `https://api.github.com/repos/${repo}/releases/latest`;
      const res = await fetch(apiUrl, {
        headers: {
          "user-agent": "cqradio-app-stats/1.0",
          accept: "application/vnd.github+json",
        },
        // Cloudflare Workers edge cache option (ignored by standard TS libs if untyped).
        ...({ cf: { cacheTtl: 300, cacheEverything: true } } as RequestInit),
      });

      if (res.ok) {
        const data = (await res.json()) as GitHubRelease;
        const assets: Record<string, number> = {};
        let total = 0;
        for (const a of data.assets ?? []) {
          if (a.name && typeof a.download_count === "number") {
            assets[a.name] = a.download_count;
            total += a.download_count;
          }
        }
        github = {
          available: true,
          tag: data.tag_name ?? null,
          published_at: data.published_at ?? null,
          total_downloads: total,
          assets,
        };
      }
    } catch {
      // Keep honest unavailable state on network/rate-limit failure.
    }
  }

  return new Response(
    JSON.stringify(
      {
        private_alpha: isPrivateAlpha,
        repo,
        redirects,
        github,
        privacy: "aggregate-only; no IPs, cookies, or PII stored",
      },
      null,
      2,
    ),
    {
      status: 200,
      headers: {
        "content-type": "application/json; charset=utf-8",
        "cache-control": "public, max-age=120",
        "x-robots-tag": "noindex, nofollow, noarchive",
      },
    },
  );
}
