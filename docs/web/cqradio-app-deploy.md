# Deploying `cqradio.app` (Cloudflare Pages, Privacy Gate & Metrics)

Guide to deploy [`website-app/`](../../website-app) to **`cqradio.app`** on **Cloudflare Pages**, keep it completely hidden from the public and search engines during Private Alpha, and enable cookie-free usage and download metrics with **zero telemetry in `cq-sentinel` or CQ Studio**.

> **Live deployment status (2026-12-25):**
> - **Hosting & Domain:** Deployed on **Cloudflare Pages** (`cqradio-app.pages.dev`). Custom domain **`cqradio.app`** is **`active`** with a proxied CNAME record created.
> - **KV Metrics Binding:** `CQ_STATS` KV namespace (`aac5eee42d4741069c3e108e10d6f958`) is bound and verified (`"bound": true` on `/api/stats`, aggregate-only counters, zero PII/IPs).
> - **Private Alpha Gate:** Protected by `SITE_GATE_PASSWORD` HTTP Basic Auth (`401` unauthenticated, `200` on `/robots.txt` returning `Disallow: /`, `200` authenticated). Credentials are stored solely in Bitwarden item `cqradio.app Private Alpha` — never commit or write any password or token.
> - **Downloads:** `/dl/*` remains HTTP `503` while `RELEASE_VERSION = "private-alpha"`.

---

## 1. Check Available Cloudflare Credentials (Without Exposing Secrets)

On `oracle-server` (or your workstation), check whether `wrangler`, environment tokens, or a Bitwarden item exist without printing secret values:

```bash
# Check CLI & env var names only
which wrangler || echo "wrangler not installed"
env | grep -iE 'CLOUDFLARE|CF_' | cut -d= -f1

# Check Bitwarden CLI availability (if used on oracle-server)
test -x /home/ubuntu/.local/bin/bw-vault && echo "bw-vault available"
# Inspect item names only (never dump values into logs/chat):
# bw-vault list | grep -i cloudflare
```

> **Current environment status (2026-12-25 on `oracle-server`):** `wrangler` is not installed globally and no `CLOUDFLARE_API_TOKEN` is exported in the shell. Do **not** install heavy global `node_modules` on low-disk servers; deploy either from the **Cloudflare Dashboard** (Git integration, 0 local disk used) or run `npx --yes wrangler@latest` from a machine with room.

---

## 2. DNS & Cloudflare Pages Setup (1-Minute Path)

1. **Add `cqradio.app` to Cloudflare** (Free plan) and update your registrar nameservers to the two assigned Cloudflare nameservers.
2. **Create Pages project**:
   - Dashboard → **Workers & Pages** → **Create** → **Pages** → **Connect to Git** → select `pescrv/cq`.
   - **Project name:** `cqradio-app`
   - **Production branch:** `main`
   - **Framework preset:** `None`
   - **Build command:** *(empty)*
   - **Build output directory:** `website-app`
3. **Custom domain**:
   - Project → **Custom domains** → **Set up a custom domain** → `cqradio.app` (and optionally `www.cqradio.app` redirecting to apex).
   - Cloudflare provisions TLS automatically and configures the proxied DNS record.

### Alternative: Direct CLI Upload (from a machine with Wrangler)

```bash
export CLOUDFLARE_API_TOKEN="<your-pages-edit-token>"
cd website-app
npx --yes wrangler@latest pages project create cqradio-app --production-branch=main
npx --yes wrangler@latest pages deploy . --project-name=cqradio-app
```

---

## 3. Keep `cqradio.app` Completely Hidden (Private Alpha)

Search-engine suppression is **already baked in**:
- `website-app/robots.txt` → `Disallow: /`
- `website-app/index.html` → `<meta name="robots" content="noindex, nofollow, noarchive">`
- `website-app/_headers` → `X-Robots-Tag: noindex, nofollow, noarchive`

To block **all public human/bot access** as well, pick one option:

### Option A (Recommended): Cloudflare Access (Zero Trust) — Free up to 50 Users
1. Cloudflare Dashboard → **Zero Trust** → **Access** → **Applications** → **Add an application** → **Self-hosted**.
2. **Application name:** `cqradio.app Private Alpha`
3. **Application domain:** `cqradio.app` (and `*.cqradio-app.pages.dev` if you want preview URLs gated too).
4. **Policy:**
   - Name: `Owner & Beta Testers`
   - Action: `Allow`
   - Include → **Emails**: add your email (and later the 10–20 Closed Ham Beta emails).
5. **Login method:** **One-time PIN** (email OTP — zero extra IdP setup needed).
6. Save. Anyone without an allowlisted email sees the Cloudflare Access login gate before a single byte of the site loads.

### Option B (Fallback): Password Gate via Pages Middleware
`website-app/functions/_middleware.ts` is already included and **disabled by default**. To enable HTTP Basic Auth instead of Cloudflare Access:

```bash
# Default username is "cq" (override with SITE_GATE_USER if desired)
npx --yes wrangler@latest pages secret put SITE_GATE_PASSWORD --project-name=cqradio-app
```

Remove the secret (`pages secret delete SITE_GATE_PASSWORD`) to disable it. Note that `/robots.txt` stays readable so crawlers still receive `Disallow: /`.

---

## 4. Privacy-First Web & Download Metrics

Core rule from `docs/OSS_STRATEGY.md`: **zero telemetry inside `cq-sentinel` or CQ Studio**. All metrics live strictly on the web layer with no cookies, no GDPR banner, no IPs, and no PII.

### 4.1 Traffic: Cloudflare Web Analytics (Cookieless, Free)
1. Cloudflare Dashboard → **Analytics & Logs** → **Web Analytics** → **Add a site** → `cqradio.app`.
2. Copy the JS snippet token.
3. Uncomment the `<script defer src="https://static.cloudflareinsights.com/beacon.min.js" ...>` block at the bottom of `website-app/index.html` and paste your token.
4. `website-app/_headers` CSP already permits `https://static.cloudflareinsights.com` and `https://cloudflareinsights.com`.

### 4.2 Download Redirector & Counters (`/dl/<artifact>` + KV)
`website-app/functions/dl/[artifact].ts` redirects official downloads with `302` while incrementing **only aggregate counters** (`dl:total`, `dl:platform:<target>`, `dl:day:<YYYY-MM-DD>`, `dl:version:<tag>:<target>`):

Supported artifacts:
`linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`, `win-x64`, `deb`, `rpm`.

To activate KV counting:
```bash
npx --yes wrangler@latest kv namespace create CQ_STATS
```
Bind the namespace in **Pages Project → Settings → Functions → KV namespace bindings** as:
- **Variable name:** `CQ_STATS`
- **KV namespace:** `<your CQ_STATS namespace>`

(Or uncomment `[[kv_namespaces]]` in `website-app/wrangler.toml` and insert the namespace `id`.)

While `RELEASE_VERSION` is `"private-alpha"` (default in `wrangler.toml`), `/dl/*` returns an honest HTTP `503` JSON payload and never points to broken or unsigned links.

### 4.3 Source of Truth: GitHub Releases API (`download_count`)
`website-app/functions/api/stats.ts` exposes `GET /api/stats` returning:
- `redirects`: aggregate KV click counts per platform (if `CQ_STATS` is bound).
- `github`: real `download_count` totals and per-asset counts from `https://api.github.com/repos/pescrv/cq/releases/latest` (edge-cached for 5 minutes).

You can also query GitHub directly from any shell with zero cookies:
```bash
curl -sS https://api.github.com/repos/pescrv/cq/releases/latest \
  | jq '{tag: .tag_name, assets: [.assets[] | {name, download_count}]}'
```

---

## 5. Flipping from Private Alpha to Public Launch

- [ ] Replace the `EA4JGC / IM99UF` capture placeholder SVG in `website-app/index.html` with real, dated over-the-air captures + SigMF fixture links.
- [ ] Set `RELEASE_VERSION` (e.g. `v0.1.0`) in Pages environment variables / `website-app/wrangler.toml` and verify every `/dl/<artifact>` URL resolves to a signed artifact with matching `SHA256SUMS`.
- [ ] Remove the `noindex, nofollow, noarchive` meta tag and `X-Robots-Tag` header in `_headers`, and update `robots.txt` to `Allow: /`.
- [ ] Remove the Cloudflare Access application (or `SITE_GATE_PASSWORD` secret).
- [ ] Update the `github.com/pescrv/cq` badge from `private` to public.
