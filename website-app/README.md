# `cqradio.app` — CQ Studio / CQ Family Landing Page

Ultra-light static landing page for **`cqradio.app`**, hosted on **Cloudflare Pages** with zero build step and zero `node_modules`.

## Contents

| Path | Purpose |
| :--- | :--- |
| `index.html`, `styles.css`, `app.js` | Dark-first, crisp engineering landing page (< 50 KB total, zero external fonts, zero cookies) |
| `assets/*.svg`, `favicon.svg` | Brand SVGs derived from repo `assets/` (`cq-sentinel.svg` and `cq-studio.svg` locked to light wordmark text for dark canvas contrast) |
| `robots.txt` | `Disallow: /` while in Private Alpha |
| `_headers` | `X-Robots-Tag: noindex, nofollow, noarchive` + strict CSP & security headers |
| `wrangler.toml` | Cloudflare Pages config (`pages_build_output_dir = "."`) |
| `functions/dl/[artifact].ts` | Privacy-safe `302` download redirector (`linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`, `win-x64`, `deb`, `rpm`) with aggregate KV counters (no IP/PII) |
| `functions/api/stats.ts` | Read-only aggregate stats combining KV redirect counts and GitHub Releases API `download_count` |
| `functions/_middleware.ts` | Optional Basic Auth gate (disabled unless `SITE_GATE_PASSWORD` secret is set) |

## Local Preview

```bash
python3 -m http.server 8080 --directory website-app
# Open http://localhost:8080
```

## Deploy & Privacy Gate

See the full step-by-step guide in [`docs/web/cqradio-app-deploy.md`](../docs/web/cqradio-app-deploy.md).
