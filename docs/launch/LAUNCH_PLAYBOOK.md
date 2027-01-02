# CQ Public Launch Strategy & Marketing Playbook (`v0.1.0-alpha.1`)

> **Status:** Ready to execute (CI green ✅ · Media Kit complete ✅) · **Repo:** `https://github.com/pescrv/cq` (public) · **Web:** `https://cqradio.app` (EN) & `https://cqradio.app/es/` (ES) · **Release:** [`v0.1.0-alpha.1`](https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1)
> **Updated:** 2027-01-02 (updated Raspberry Pi 3B verification facts; moved Meteor X clip off Tue Jan 5 14:30 CET to avoid colliding with Show HN + X launch thread)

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
4. ✅ **Re-enabled `CI` workflow (`ci.yml`) and verified 100% green on `main`** (`cargo-deny` + `fmt, clippy, test`), plus disabled `HIL Nightly` until physical runner is attached.
5. ✅ **Full Launch Video Media Kit Generated & Live on `cqradio.app`:**
   - **Main Trailer (47 s, 1080p, 14 MB):** `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (`https://cqradio.app/assets/video/cq-trailer.mp4`) · Master HQ (83 MB): `/mnt/data/cq/launch/cq-v0.1.0-alpha.1-tour-1080p.mp4`
   - **Full How-To Walkthroughs (4m 43s, 1080p, 13 MB web / 30 MB HQ, EN & ES):**
     - EN: `/home/ubuntu/cq/website/assets/video/cq-howto-en.mp4` (`https://cqradio.app/assets/video/cq-howto-en.mp4`)
     - ES: `/home/ubuntu/cq/website/assets/video/cq-howto-es.mp4` (`https://cqradio.app/assets/video/cq-howto-es.mp4`)
   - **5 Thematic Feature Clips (16–25 s, 1080p, 0.8–3.4 MB, EN & ES):** `/mnt/data/cq/launch/clips/cq-{1..5}-{en,es}.mp4`
     1. `cq-1-repetidores` (24.4 s — local repeaters & NFM, simulated signal noted)
     2. `cq-2-aviones` (21.0 s — live ADS-B aircraft map, real Dublin recording)
     3. `cq-3-meteor` (25.5 s — Meteor-M2 weather satellite decoding)
     4. `cq-4-movil` (20.3 s — `cq-sentinel` + CQ Studio on phone/browser)
     5. `cq-5-pases` (16.5 s — 48h Meteor pass prediction via CLI & Studio)
   - **Looping Meteor-M2 GIFs (14.8 s, 4.6 MB, EN & ES):** `/mnt/data/cq/artifacts/social/meteor-n2-4-formandose{,-en}.gif`
6. *(Optional bonus)* Snap 1 real desk photo of your physical RTL-SDR Blog V4 + antenna for `r/amateurradio` / `r/RTLSDR`, upload `assets/github-social-preview-1280x640.png` in GitHub Settings, and pin Discussion #1.

---

## 2b. Channel-to-Video Matrix (Which Video Goes Where)

| Channel | Primary Media Asset | Secondary / Reply Media |
| :--- | :--- | :--- |
| **X / Twitter (Launch Hero)** | `cq-trailer.mp4` (47 s, 14 MB) | Reply with `cqradio.app` + link to `cq-howto-en.mp4` |
| **X / Twitter (Drip Days +2 to +14)** | `cq-2-aviones-en.mp4` → `cq-3-meteor-en.mp4` → `cq-4-movil-en.mp4` → `cq-1-repetidores-en.mp4` → `cq-5-pases-en.mp4` | One clip every 2–3 days keeps momentum compounding |
| **Show HN** | Link to `https://github.com/pescrv/cq` (trailer already embedded in README!) | Mention `https://cqradio.app` + `cq-howto-en.mp4` in author comment |
| **`r/RTLSDR`** | Upload `cq-trailer.mp4` natively as Reddit video (or `cq-2-aviones-en.mp4` + `cq-3-meteor-en.mp4`) | Link `cq-howto-en.mp4` in post body / top comment |
| **`r/SDR`** | Upload `cq-3-meteor-en.mp4` (25.5 s) or `meteor-n2-4-formandose-en.gif` | Link `cq-trailer.mp4` & `cqradio.app` |
| **`r/amateurradio`** | `cq-1-repetidores-en.mp4` or real desk photo + `cq-howto-en.mp4` link | Mention `cq-5-pases-en.mp4` |
| **`r/selfhosted` / `r/homelab`** | Upload `cq-4-movil-en.mp4` (20.3 s — radio by antenna, UI on phone!) | Link `cq-trailer.mp4` + `cq-howto-en.mp4` |
| **`RTL-SDR.com` Pitch Email** | Direct links to `https://cqradio.app/assets/video/cq-trailer.mp4` & `cq-howto-en.mp4` (or YouTube uploads) + attach `full-default-1x.png` | Offer raw Meteor/ADS-B captures |
| **Foro URE / Telegram EA (ES)** | `cq-trailer.mp4` + `https://cqradio.app/assets/video/cq-howto-es.mp4` + `cq-3-meteor-es.mp4` / `meteor-n2-4-formandose.gif` | Drip `cq-1..5-es.mp4` in EA groups without spamming |
| **YouTube (Own Channel)** | Upload HQ `cq-v0.1.0-alpha.1-tour-1080p.mp4` (83 MB) + `cq-howto-en-1080p.mp4` + `cq-howto-es-1080p.mp4` (with chapters from `chapters.txt`!) | Shorts: vertical/1080p `cq-2-aviones` & `cq-3-meteor` |
| **LinkedIn** | Upload `cq-trailer.mp4` natively (14 MB, 47 s) | Link `cqradio.app` + `github.com/pescrv/cq` |

---

## 3. Best Day & Time to Launch (Calendar Analysis: Jan 1 – Jan 19, 2027)

Today is **Friday, January 1, 2027 (New Year's Day)**:

- **Today (Fri Jan 1) — What YES / What NO:**
  - **YES (Optional Soft Warm-up on X, 17:00–20:00 CET / 11:00–14:00 EST):** Upload **`cq-trailer.mp4`** with the 1-line DecSIG-style tweet on X (and upload the 3 videos to YouTube so links are live). People scroll X lazily from the couch on Jan 1 afternoon with almost zero competing launches — AND you still have **5 separate 20 s clips (`cq-1..5`)** to drip for 2 weeks!
  - **NO today:** Do **NOT** post Show HN, `r/RTLSDR`, `r/rust`, `RTL-SDR.com`, LinkedIn, or Foro URE today — New Year's Day has the lowest workday/forum velocity of the year.
- **Sat Jan 2 – Sun Jan 3 (Weekend Warm-up):**
  - Great for uploading YouTube walkthroughs (`cq-howto-en/es`), doing the 2 GitHub UI clicks (Social Preview + Pin Discussion #1), and optionally dropping **`cq-2-aviones-en.mp4`** on X (Sun Jan 3) or testing **`r/amateurradio`** on Sun Jan 3 afternoon (though **Sat Jan 9 / Sat Jan 16** is stronger).
- **Avoid Mon Jan 4 for primary launch:** First workday back = inbox overload.
- **Spain caveat (Jan 5–6):** Tue Jan 5 (Cabalgata) and **Wed Jan 6 (Día de Reyes, national holiday)** are dead days for Spanish audiences (URE, EA Telegram, Spanish LinkedIn).
- **Two Strong Main Launch Windows:**
  - **Option A — Fast Post-New-Year Launch (Great if you drop X teaser Jan 1–3): Main Wave starts Tue Jan 5, 2027** (Show HN at **14:30 CET** + X launch thread at **14:40 CET** + `r/rust` Wed Jan 6 + `r/RTLSDR` & `RTL-SDR.com` & URE **Thu Jan 7** right after Reyes + X drip #2 `cq-3-meteor-en.mp4` **Fri Jan 8** + `r/amateurradio` Sat Jan 9 + `r/selfhosted` Sun Jan 10).
  - **Option B — Peak Non-Holiday Traffic: Main Wave starts Tue Jan 12, 2027** (zero holidays in US/EU/Spain; drip X clips Jan 1–11 to warm up, then fire Show HN Jan 12 at **14:30 CET** + X launch thread at **14:40 CET** → `r/rust` Jan 13 → `r/RTLSDR` + `RTL-SDR.com` + URE Jan 14 → X drip #2 `cq-3-meteor-en.mp4` Jan 15 → `r/amateurradio` Jan 16 → `r/selfhosted` Jan 17).

### Staggered Wave Schedule (with Video Drip Cadence)

| Wave | Recommended Date (Opt A / Opt B) | Time (CET / EST) | Channels & Video Asset | Goal |
| :--- | :--- | :--- | :--- | :--- |
| **Warm-up (Optional)** | **Fri Jan 1** *(17:00–20:00 CET)* | **18:00 CET** (12:00 EST) | **X (Hero single tweet + `cq-trailer.mp4`)** + upload `cq-trailer` & `cq-howto-en/es` to **YouTube** | Couch-scrolling visibility on X; live YouTube URLs ready |
| **Warm-up 2** | **Sun Jan 3** | **17:00 CET** (11:00 EST) | **X drip #1 (`cq-2-aviones-en.mp4` — real Dublin ADS-B)** | Build pre-HN momentum with real RF proof |
| **Wave 1: Systems** | **Tue Jan 5** | **14:30 CET** (08:30 EST) / **14:40 CET** (08:40 EST) | **Show HN** at **14:30 CET** (`github.com/pescrv/cq`, trailer in README) + **X launch thread** at **14:40 CET** (`cq-2-aviones-en.mp4` — trailer already posted on Jan 1; GitHub link goes in a reply, not in the post with video). *(Meteor clip moved to Fri Jan 8 so it doesn't collide with the launch thread.)* | Core technical credibility, GitHub stars, Rust/DSP devs |
| **Wave 1b: Rust** | **Wed Jan 6** *(or Wed Jan 13)* | **15:00 CET** (09:00 EST) | **`r/rust`** + **This Week in Rust** PR | Rust systems devs; DSP/USB reviewers |
| **Wave 2: SDR + Press** | **Thu Jan 7** *(or Thu Jan 14)* | **15:30 CET** (Reddit) / **19:30 CET** (Email NZ + EA) | **`r/RTLSDR`** (native `cq-trailer.mp4` or `cq-2-aviones-en.mp4`), **`RTL-SDR.com` email** (links to `cq-trailer` + `cq-howto-en`), **Foro URE + Telegram EA** (`cq-trailer` + `cq-howto-es` + `meteor-n2-4-formandose.gif`) | Highest-intent SDR users + editorial coverage + EA testers |
| **Wave 2b: X Drip** | **Fri Jan 8** *(or Fri Jan 15)* | **17:00 CET** (11:00 EST) | **X drip #2 (`cq-3-meteor-en.mp4`)** *(moved from Tue Jan 5 14:30 CET)* | Weather satellite showcase without crowding launch day |
| **Wave 3: Weekend Shack** | **Sat Jan 9** *(or Sat Jan 16)* | **15:30 CET** (09:30 EST) | **`r/amateurradio`** (`cq-1-repetidores-en.mp4` / shack photo + `cq-howto-en`), **`r/SDR`** (`cq-3-meteor-en.mp4`), **X drip #3 (`cq-4-movil-en.mp4`)** | Weekend ham radio operators tinkering at the desk |
| **Wave 3b: Homelab** | **Sun Jan 10** *(or Sun Jan 17)* | **16:00 CET** (10:00 EST) | **`r/selfhosted`** / **`r/homelab`** (`cq-4-movil-en.mp4` — radio by antenna, UI on phone!) | Headless remote receiver adopters |
| **Wave 4: Long Tail & Pro** | **Tue Jan 12 – Tue Jan 19** | **09:00 CET** | **LinkedIn** (`cq-trailer.mp4`), **X drips #4–5 (`cq-1-repetidores-en.mp4`, `cq-5-pases-en.mp4`)**, **SignPath Foundation** app, **YouTube SDR creators** (link `cq-trailer` + `cq-howto-en`) | Sustained discovery + Windows code signing |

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
- *"Has it actually been tested on a Raspberry Pi?"* → Yes, on a **Pi 3B**, with two distinct setups and honest caveats: (1) as an `rtl_tcp` IQ source feeding `cq-sentinel` on a NAS overnight (Dec 30–31, 2026: 13,804 ADS-B messages from 118 aircraft, ACARS from `AA0068` Miami→Madrid, 2 DMR frames — HF <24 MHz failed, the wrapper script restarted due to a quoting bug, and the Pi logged undervoltage warnings); and (2) running a local **32-bit `armv7l` (`armhf`)** build of `cq-sentinel` (`0.0.1`) directly on the Pi 3B for an FM repeater sweep since Dec 31 (captured `EA4CZR-R` and `ED4YAJ` on Jan 1). The **ARM64 release binary (`v0.1.0-alpha.1`) has not been tested on a Raspberry Pi yet**.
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
