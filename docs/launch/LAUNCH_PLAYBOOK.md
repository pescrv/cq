# CQ Public Launch Strategy & Marketing Playbook (`v0.1.0-alpha.1`)

> **Status:** Ready to execute · **Repo:** `https://github.com/pescrv/cq` (public) · **Web:** `https://cqradio.app` (EN) & `https://cqradio.app/es/` (ES) · **Release:** [`v0.1.0-alpha.1`](https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1)
> **Prepared:** 2026-12-30 (for January 2027 launch waves)

---

## 1. Strategic Positioning (The Core Narrative)

CQ enters a skeptical, deeply technical market (ham radio + SDR + Rust systems). Both **radio amateurs** and **Hacker News** instantly smell hype. Our moat is **radical engineering honesty**:

- **The Problem:** Running a reliable headless RTL-SDR station (Linux / Raspberry Pi / desktop) normally means duct-taping `rtl_sdr` + `rtl_tcp` + `sdrpp` + `ffmpeg` + `satdump` + `direwolf` + Python scripts — and watching it hang on a USB hiccup.
- **The Solution:** **CQ** — one ~3 MB compressed native Rust binary (`cq-sentinel`) with zero-alloc hot-path DSP, lock-free ring buffers, real USB unplug/replug recovery, native clean-room decoders, a receive-only MCP server (`rigctld` lineage, not AI hype), and an optional web workstation (**CQ Studio** with `Full` / `Simple` / `Field` + Gamepad HUD).
- **The Proof:** Real numbers separated transparently into **3 verification tiers** (On-air real RF vs. independent oracles/captures vs. synthetic-only). Zero fake waterfalls, zero fabricated S-units (`dBFS` + `SNR dB` only), zero accounts, zero telemetry, `AGPL-3.0-or-later` (`cq-protocol` `MIT OR Apache-2.0`).

### Hard Guardrails (NEVER Break These)
- **Never say:** *"AI-powered SDR"*, *"RF AI Copilot"*, *"replaces/kills SDR++/SatDump/WSJT-X"*, *"built in a weekend"*.
- **Never pass off** `--device sim` screenshots as real RF (always label simulator captures explicitly, or pair with real RTL-SDR Blog V4 clips/photos).
- **Never beg for GitHub stars** or pitch paid plans/subscriptions on launch day.
- **Always credit upstream giants:** `SDR++` (Alexandre Rouma), `SatDump` (Aang23 & contributors), `WSJT-X` (Joe Taylor K1JT & team), `Dire Wolf` (John Langner WB2OSZ), `Osmocom rtl-sdr`, `RTL-SDR Blog`, `bastibl/rtlsdr-nusb`, `readsb`/`dump1090`, and `Hamlib`.

---

## 2. Step 0 — Pre-Launch Hygiene Fixes (Do BEFORE Posting Anywhere)

Audit performed on `2026-12-30` caught **6 high-impact leaks** that will cost conversions if left unfixed when HN/Reddit hits the repo:

1. ✅ **Fix broken `cqradio.dev` links across `README.md`, `Cargo.toml`, `GOVERNANCE.md`, `TRADEMARK.md`, `ROADMAP.md`, and `packaging/*`** — migrated to `https://cqradio.app`.
2. ✅ **Fill GitHub Repo Metadata (`homepageUrl`, `topics`, `Discussions`):**
   - Configured `https://cqradio.app`, 13 topics, Discussions enabled + pinned welcome post in `Announcements`.
   - *(Manual UI step)* Upload `assets/github-social-preview-1280x640.png` in **GitHub → Settings → General → Social preview** (GitHub API does not expose social preview upload).
3. ✅ **Add PNG `og:image` for `cqradio.app`:**
   - Generated seamless 1200×630 `website/assets/img/og-card.png` and updated `og:image` / `twitter:image` in `website/index.html` and `website/es/index.html`.
4. ✅ **Re-enabled `CI` workflow (`ci.yml`)** on public repo `pescrv/cq`.
5. **Record 2 Real-Hardware Media Assets (10× engagement multiplier):**
   - **Asset A (25–30 s screen recording / MP4 or GIF):** Plug in physical RTL-SDR Blog V4 → `cq-sentinel doctor` → `cq-sentinel serve` → live ADS-B or FM waterfall in CQ Studio → optional unplug/replug showing 0 drops!
   - **Asset B (1 real desk/antenna photo):** Physical RTL-SDR Blog V4 + antenna on desk/balcony next to CQ Studio (`r/RTLSDR` and `r/amateurradio` strongly favor real shack photos over sterile marketing graphics).
6. **Fresh-machine install smoke test:**
   - Download the actual `.deb` or `.tar.gz` from `v0.1.0-alpha.1` on a clean shell/VM, verify `sha256sum -c SHA256SUMS`, run `cq-sentinel --help`, `cq-sentinel decode --list`, and `cq-sentinel serve --device sim`.

---

## 3. Best Day & Time to Launch (Calendar Analysis: Jan 2027)

Today is **Wednesday, Dec 30, 2026**. Timing right around New Year's is make-or-break:

- **NEVER launch Dec 31 – Jan 3:** New Year's Eve, New Year's Day, and holiday travel weekend = minimal traffic on HN, Reddit, and editorial desks.
- **Avoid Mon Jan 4 for primary launch:** First workday back = overflowing inboxes and low browsing patience. Great day for **Step 0 fixes + smoke test + Discussions welcome post**.
- **Spain caveat (Jan 5–6):** Tuesday Jan 5 (Cabalgata) and **Wednesday Jan 6 (Día de Reyes, national holiday)** are dead days for Spanish audiences (URE, EA Telegram groups, Spanish LinkedIn).
- **Two Strong Launch Windows:**
  - **Option A — Peak Post-Holiday Traffic (RECOMMENDED): Start Tuesday, Jan 12, 2027.**
    Zero holidays in US, Europe, or Spain; devs and editors are fully back at desks; gives you Jan 1–11 to polish Step 0, capture real Blog V4 media, and optionally ship a tiny `v0.1.0-alpha.2` if needed.
  - **Option B — Fast Launch Right After New Year's: Start Tuesday, Jan 5, 2027 (International) + Thursday, Jan 7, 2027 (Spain/URE).**
    Good if you want momentum immediately. International Show HN on Jan 5 still performs well (slightly lower competition than Jan 12!), while delaying URE/Spain to Thu Jan 7 avoids Reyes completely.

### Staggered Wave Schedule (Why Staggering Wins)
Never blast every platform on the same day. Staggering lets you:
1. Answer **every single comment** thoughtfully in the first 2 hours (huge ranking signal on HN & Reddit).
2. Catch and patch any install/README friction from Wave 1 before pitching journalists (`RTL-SDR.com`) in Wave 2.
3. Build compounding social proof (GitHub stars & real user issues from Wave 1 validate Wave 2 & 3).

| Wave | Recommended Date (Opt A / Opt B) | Time (CET / EST) | Channels | Goal |
| :--- | :--- | :--- | :--- | :--- |
| **Prep (Step 0)** | Jan 2–4 (or Jan 4–11) | Any | GitHub repo, `README.md`, `cqradio.app` OG PNG, real V4 video clip, GitHub Discussions welcome, `SDRStudio` legacy banner | Zero broken links; real visual proof ready |
| **Wave 1: Systems & Rust** | **Tue Jan 12** *(or Tue Jan 5)* | **14:30 CET** (08:30 EST) | **Show HN** (`show-hn.md`), **X thread + mastodon.radio** (`mastodon-x-threads.md`) | Core technical credibility, stars, Rust/DSP contributors |
| **Wave 1b: Rust Ecosystem** | **Wed Jan 13** *(or Wed Jan 6)* | **15:00 CET** (09:00 EST) | **`r/rust`** (`reddit-rust-and-selfhosted.md`), **This Week in Rust** PR | Rust systems devs; DSP/USB reviewers |
| **Wave 2: SDR Core + Press** | **Thu Jan 14** *(or Thu Jan 7)* | **15:30 CET** (09:30 EST) | **`r/RTLSDR`** (`reddit-rtlsdr.md`), **RTL-SDR.com pitch email** (`rtlsdr-com-pitch.md` — send 19:00–21:00 CET = NZ morning!) | Highest-intent SDR users + editorial coverage |
| **Wave 2b: Spain / EA** | **Thu Jan 14** *(or Thu Jan 7)* | **19:30 CET** | **Foro URE + Telegram/Discord EA** (`ure-ea-es.md`) | Local ham testers, CNAF bandplan feedback |
| **Wave 3: Weekend Shack** | **Sat Jan 16** *(or Sat Jan 9)* | **15:30 CET** (09:30 EST) | **`r/amateurradio`** (`reddit-amateurradio.md`), **`r/SDR`** cross-angle | Weekend ham radio operators tinkering at the desk |
| **Wave 3b: Homelab / Pi** | **Sun Jan 17** *(or Sun Jan 10)* | **16:00 CET** (10:00 EST) | **`r/selfhosted`** or **`r/homelab`** (`reddit-rust-and-selfhosted.md`) | Headless Raspberry Pi 24/7 sentinel adopters |
| **Wave 4: Long Tail & Pro** | **Tue Jan 19+** | **09:00 CET** | **LinkedIn** (`mastodon-x-threads.md`), **SignPath Foundation** application, **YouTube SDR creators** (`outreach-emails.md`), **Awesome-SDR** PRs | Sustained discovery + Windows signing |

---

## 4. Day-Of Execution Checklist (Show HN & Reddit Rules)

### Show HN Playbook
1. Submit between **14:15 and 15:15 CET (08:15–09:15 EST)** on **Tuesday, Wednesday, or Thursday**.
2. **Link target:** Link to `https://github.com/pescrv/cq` (HN rewards direct code/README links with an immediate architectural diagram and verification table; mention `https://cqradio.app` in the top-level author comment).
3. **Post the author comment within 60 seconds** of submitting (draft ready in [`show-hn.md`](show-hn.md)).
4. **Stay online for 3–4 hours** to reply rapidly, concisely, and non-defensively to every comment.
5. **Never ask friends to upvote** on HN (their voting ring detector instantly penalizes the post).

### Hostile / Skeptical Comment Playbook (Pre-Prepared Answers)
- *"Why AGPL-3.0 instead of MIT?"* → Statically/compatibly linking `rtl-sdr-blog` (`GPL-2.0-or-later`) requires copyleft anyway; AGPL closes the cloud/SaaS loophole on `serve`/`mcp` while keeping the wire/MCP protocol crate (`cq-protocol`) `MIT OR Apache-2.0` so anyone can build clients under any license.
- *"Why another SDR app when SDR++ / SatDump / OpenWebRX exist?"* → Those are great and explicitly credited! CQ is specifically for headless CLI + multi-VFO daemon + clean-room Rust decoders + RX-only MCP in one ~3 MB binary with zero Python/OpenGL/ffmpeg glue.
- *"Is this vibe-coded AI slop?"* → Point directly to `crates/cq-dsp/tests/zero_alloc.rs`, the 4.5 h 0-drop soak, real physical USB unplug/replug test (`Dev 022 → 023`), WSJT-X `ft8sim` 46/50 @ -20 dB, and our explicit "what is NOT verified yet" table + `AI_POLICY.md`.
- *"Why does a radio tool need MCP / AI?"* → It doesn't! MCP is completely optional (`cq-sentinel mcp` isn't even started unless you run it). It's just a typed RX-only RPC layer in the lineage of `rigctld`/Hamlib so you can ask a headless Pi sentinel *"what was heard on 2m today?"* or *"show the last Meteor image"* without writing ad-hoc glue scripts.
- *"Unsigned macOS/Windows binaries!"* → Transparently explain it's `v0.1.0-alpha.1` by an indie ham: Windows SignPath Foundation OSS application goes in now that the repo is public; macOS notarization awaits Apple Developer Program funding/sponsorship (`xattr -d com.apple.quarantine` or `cargo build --release` works today).

---

## 5. Drafts Index (All Ready to Copy)

| File | Channels Covered | Language |
| :--- | :--- | :--- |
| [`show-hn.md`](show-hn.md) | Show HN title + immediate author comment | EN |
| [`reddit-rtlsdr.md`](reddit-rtlsdr.md) | `r/RTLSDR` + adapted `r/SDR` post | EN |
| [`reddit-amateurradio.md`](reddit-amateurradio.md) | `r/amateurradio` (ham-to-ham) | EN |
| [`reddit-rust-and-selfhosted.md`](reddit-rust-and-selfhosted.md) | `r/rust`, `r/selfhosted` / `r/homelab`, This Week in Rust | EN |
| [`rtlsdr-com-pitch.md`](rtlsdr-com-pitch.md) | Editorial email pitch to `RTL-SDR.com` (+ polite 7-day follow-up) | EN |
| [`mastodon-x-threads.md`](mastodon-x-threads.md) | `mastodon.radio`, X/Twitter launch thread, LinkedIn (EN + ES) | EN / ES |
| [`ure-ea-es.md`](ure-ea-es.md) | Foro URE + Telegram/WhatsApp/Discord EA ham snippets | ES |
| [`outreach-emails.md`](outreach-emails.md) | YouTube SDR creators, SignPath Foundation prep, GitHub Discussions welcome, `pescrv/SDRStudio` legacy banner | EN / ES |
