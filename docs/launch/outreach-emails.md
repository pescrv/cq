# Launch Drafts: Emails, GitHub Discussions, SignPath & Legacy Repo Banner

---

## 1. 1-to-1 Outreach Email to SDR / Ham YouTube Creators (Wave 4 — Selective)

> **When to send:** **Week 2–3 (Tue Jan 19+)**, *after* Wave 1–3 feedback is folded in (ideally with `v0.1.0-alpha.2` or once Windows/Linux installers have zero rough edges).
> **Best initial targets (technical Linux/SDR creators who cover early OSS tools):**
> - **Tech Minds** (Matt, M0IAX / Linux & RTL-SDR V4 fan)
> - **SignalsEverywhere** (Sarah — loves new Linux/Rust SDR tools & decoders)
> - **Saveitforparts** (loves satellites, Meteor LRPT, handheld/Field setups like ROG Ally!)
> - **Andreas Spiess** (LoRa / Meshtastic / Raspberry Pi / engineering benchmarks)
> - **Spanish ham/SDR channels** (e.g., EA4HFO / local EA tech hams — translate to brief Spanish version)
>
> **Rule:** Personalize the bracketed line `[PERSONALIZED HOOK]` with a *specific* recent video of theirs you actually watched. Keep it under 160 words!

**Subject:** Built an open-source single-binary Rust SDR engine + Field/Gamepad UI (`CQ`)

Hi [NAME],

I really enjoyed your recent video on [PERSONALIZED HOOK — e.g., testing the RTL-SDR Blog V4 on Linux / handheld portable SDR setups / Meteor-M2 LRPT].

I'm Pablo (**EA4JGC**), and I just open-sourced **CQ (`v0.1.0-alpha.1`)** — a single ~3 MB native Rust SDR engine (`cq-sentinel`) and web UI (`CQ Studio`) designed to replace the usual `rtl_tcp` + `ffmpeg` + `satdump` + Python glue on Linux/Raspberry Pi (`AGPL-3.0-or-later`, zero cloud/accounts).

A few bits that might be right up your alley:
- **Real Blog V4 reliability:** 4.5 h soak @ 2.048 MSPS with 0 dropped blocks (~9 MB RAM), plus real physical USB unplug/replug recovery without killing the daemon.
- **3 UI modes:** Full workstation, Simple, and a touch-first **Field** mode with **Gamepad HUD** (tested for phone + ROG Ally).
- **Honest verification matrix:** Live ADS-B, NFM/CTCSS, Meteor-M2 LRPT (72k, >99.9% pixel match vs SatDump on 120 s slice), FT8 (`ft8sim` 46/50 @ -20 dB), and LoRa SF7–12 — with untested hardware/decoders explicitly flagged.

Web & 4-min walkthrough: https://cqradio.app (47 s trailer: https://cqradio.app/assets/video/cq-trailer.mp4)
Repo & binaries: https://github.com/pescrv/cq

Zero pressure at all — just thought you'd find it cool to poke at. Happy to jump in if you ever test it and hit a snag.

73 de Pablo (`EA4JGC`)

---

## 2. GitHub Discussions Welcome Post (Post on Day 0 right after enabling Discussions)

> **Category:** `Announcements` (Pin it!)

**Title:** `Welcome to CQ Discussions — Hardware Reports, Bandplans & Show Your Station (v0.1.0-alpha.1)`

Welcome! Thanks for checking out **CQ** (`cq-sentinel` + `CQ Studio`).

We just opened the repository publicly with **`v0.1.0-alpha.1`**, and this Discussions board is the home for everything that isn't a structured bug report:

- **Hardware & OS reports:** Tried `cq-sentinel` on a Raspberry Pi, Debian/Ubuntu, Fedora/Bazzite, Apple Silicon Mac, or Windows? Paste your `cq-sentinel doctor --json` output and let us know what worked (or broke!).
- **Bandplans (`bandplans/*.toml`):** No Git or Rust required — tell us if a frequency allocation or repeater segment in your country/IARU region needs fixing.
- **Show your station:** Share photos of your antenna/dongle setup, real SigMF captures, or Meteor/ADS-B/FT8 results.
- **Feature ideas & RFC feedback:** Before opening a large code PR (especially for new decoders or hardware drivers), start a thread here so we can align on the approach and verification oracle first.

Quick links:
- Website & docs: https://cqradio.app (ES: https://cqradio.app/es/)
- Download `v0.1.0-alpha.1`: https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1
- Real-world verification status: [`docs/RF_VERIFICATION.md`](https://github.com/pescrv/cq/blob/main/docs/RF_VERIFICATION.md)
- Roadmap: [`ROADMAP.md`](https://github.com/pescrv/cq/blob/main/ROADMAP.md)

73 de **EA4JGC** (`@pescrv`)

---

## 3. SignPath Foundation Free OSS Windows Code-Signing Application (Wave 4 / Day 2)

> **Apply at:** `https://signpath.org/projects/submit` (now unlocked because `pescrv/cq` is public and OSI-licensed `AGPL-3.0-or-later`!).
> **Prerequisite:** Publish a brief "Code Signing Policy" section in `SECURITY.md` (already drafted in `docs/launch/signing-checklist.md` — just update `cqradio.dev` → `cqradio.app`!).

**Project description blurb for the SignPath form:**
> CQ (`https://github.com/pescrv/cq`, `https://cqradio.app`) is a free, open-source (`AGPL-3.0-or-later`; `cq-protocol` `MIT OR Apache-2.0`) receive-only Software Defined Radio (SDR) engine (`cq-sentinel`) and workstation (`CQ Studio`) written in Rust. All core software is 100% open source with no proprietary dual-licensing, built transparently via GitHub Actions from tagged commits. Code signing will remove Windows SmartScreen warnings for amateur radio operators and hobbyists installing official `cq-sentinel` and `CQ Studio` Windows releases.

---

## 4. Legacy `pescrv/SDRStudio` Repository Migration Banner (Day 0)

> Add this notice to the top of `pescrv/SDRStudio/README.md` (per `docs/OSS_STRATEGY.md` §2) so anyone landing on the older repo finds CQ immediately.

```markdown
> [!IMPORTANT]
> **V1 Legacy Repository (SDR++ fork):** This repository is preserved untouched with full GPL-3.0 attribution for historical reference.
>
> Active development has moved to **[CQ (`pescrv/cq`)](https://github.com/pescrv/cq)** — a ground-up, single-binary Rust SDR engine (`cq-sentinel`) and web workstation (`CQ Studio`), with zero C++/OpenGL/Python glue.
>
> - Website & docs: **https://cqradio.app**
> - Latest release (`v0.1.0-alpha.1`): **https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1**
```
