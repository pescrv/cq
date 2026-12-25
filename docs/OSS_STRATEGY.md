# CQ V2 — Master Open Source Strategy Charter

> Finalized on 2026-12-25 before the first line of V2 Rust code. This document is the binding strategic reference for licensing, brand, governance, release engineering, community launch, credibility, and long-term sustainability.

---

## 1. License Matrix & Anti-Cannibalization Defense

### Real Legal Baseline
- **Legacy `SDR++` (`GPL-3.0`)**: Completely replaced in V2. Clean-room Rust crates written from public standards (ITU, CCSDS, AX.25, ADS-B, WSJT spec) carry zero inherited `SDR++` code.
- **`rtl-sdr-blog` (`GPL-2.0-or-later`)**: Statically linked for best-in-class Blog V4 (R828D + HF upconverter) stability. Its *"or later"* clause makes it legally combinable with **`GPL-3.0-or-later`** and **`AGPL-3.0-or-later`** (via GPLv3/AGPLv3 §13). It prevents distributing a statically linked monolithic binary under pure MIT/Apache-2.0 or closed terms.
- **`libusb-1.0` (`LGPL-2.1`)**: Cleanly combinable inside an AGPL-3.0 binary without object-relink headaches.
- **Proprietary SDR SDKs (e.g., SDRplay)**: **Never** linked or `dlopen`ed directly. Accessible solely through runtime `dlopen` of `libSoapySDR` (`BSL-1.0`).

### Final Decision
| Scope | License | Rationale |
| :--- | :--- | :--- |
| `cq-dsp`, `cq-hw`, `cq-decoders`, `cq-engine`, `cq-sentinel`, **CQ Studio** | **`AGPL-3.0-or-later`** | Prevents closed commercial forks *and* closes the SaaS/cloud loophole on `serve`/`mcp`; OSI-approved (eligible for free SignPath Foundation Windows signing); legal with `rtl-sdr-blog`. |
| `cq-protocol` | **`MIT OR Apache-2.0`** | Maximizes external ecosystem integration for wire frames, JSON/NDJSON, Thin-Stream, and MCP schemas. |
| Names, icons, logos, official channels | **`TRADEMARK.md`** | Inspired by T3 Code / Ghostty: forks may modify code freely, but **must rebrand** and disconnect from `cqradio.dev` updaters. |

**Architectural optionality**: `rtl-sdr-blog` is isolated behind the `SdrBackend` trait and Cargo feature `hw-rtlsdr-c` so a future pure-Rust USB stack (`nusb` + clean-room R828D) remains possible without rewriting callers.

---

## 2. Naming, Brand & Repository Architecture

Legacy names `SDR Sentinel` and `SDRStudio` were retired due to verified collisions (`SDRSentinel/SDRPlusPlus`, `rtg-engineering/rf-sentinel`, `sdrstudio.com`, FlexRadio `SDRStudio` `w9tvx/SdrStudioRelease`, `thebuyan/sdr-studio`).

| Asset | Final Identifier | Notes |
| :--- | :--- | :--- |
| Brand Family | **`CQ`** | Short, iconic, universal amateur radio call (*"calling any station"*), inspired by T3's family pattern. |
| CLI / Daemon / MCP | **`CQ Sentinel`** · binary **`cq-sentinel`** | Avoids PATH/Homebrew/crates.io conflict with `mozilla-ai/cq` (`cq` crate taken). |
| Desktop UI | **`CQ Studio`** | Tauri v2 + React 19 workstation. |
| Monorepo | **`github.com/pescrv/cq`** | Starts in personal account (`pescrv` / `EA4JGC`) for zero friction and founder authenticity; transferable to an Org later with perpetual GitHub redirects. |
| Crates | `cq-protocol`, `cq-dsp`, `cq-hw`, `cq-decoders`, `cq-engine`, `cq-sentinel` | All 6 verified available (404) on `crates.io` on 2026-12-25. |
| Domains | **`cqradio.dev`** (primary OSS/docs/APT/updater) + **`cqradio.app`** (optional defensive redirect / future CQ Studio web & mobile companion) | Both verified available on 2026-12-25. Updater endpoints and APT repos anchor on `cqradio.dev` so repo moves never break installed clients. |

*Legacy repo `pescrv/SDRStudio` is preserved untouched with GPLv3 attribution and will receive a clear "V1 Legacy (SDR++ fork)" banner pointing to `pescrv/cq` once V2 launches publicly.*

---

## 3. Rollout Strategy: Private → Closed Beta → Public Preview

Modeled on **Ghostty** and **Astral (`uv`)**:
1. **Private Phase 0–1 (6–8 weeks max)**: Atomic real commits (never squash into a single commit on launch) until `cq-sentinel` ships as a ~15 MB binary with 0 dropouts over 1 hour on Blog V4, `doctor --fix`, JSON/NDJSON CLI, `watch`, and RX-only `mcp`.
2. **Closed Ham Beta (2–3 weeks)**: 10–20 real radio amateurs (EA/URE peers + diverse Blog V4, Airspy, HackRF, Pluto, Linux/RPi/macOS/Windows setups) to harden `udev`, WinUSB/Zadig, and edge cases.
3. **Public Launch (`v0.1.0` / `v0.2.0`)**: Open repo only with signed/packaged installers, reproducible `benchmarks/`, and real over-the-air captures from `EA4JGC` (`IM99UF`).

---

## 4. Governance, Contributions & Anti-AI-Slop Shield

1. **Explicit BDFL (`GOVERNANCE.md`)**: Open source, not design-by-committee. RFCs in `docs/rfcs/` required before new decoders, hardware backends, protocol breaks, or TX-safety changes.
2. **`mitchellh/vouch` (`.github/VOUCHED.td`)**: Auto-closes drive-by code PRs from unvouched accounts with a polite invitation to explain the proposed change in an Issue/Discussion in their own words.
3. **Non-Coder Ham Fast Lane**: Bandplans, repeaters, hardware `doctor --json` reports, and SigMF IQ captures flow through YAML Issue templates with **zero Git/Rust/vouch barrier**.
4. **Pragmatic `AI_POLICY.md`**: Mandatory AI disclosure, full human understanding rule, max 2 open PRs per user, and mandatory deterministic synthetic/SigMF fixture regression test on any PR touching `cq-dsp` or `cq-decoders`.
5. **DCO (`Signed-off-by`) over CLA**: Frictionless Linux-kernel/CNCF standard; keeps SignPath Foundation OSS eligibility intact.

---

## 5. DevOps, Release Engineering & Dual-Tier RF CI

- **Cross-platform tag pipeline**: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` (RPi 4/5 + ARM servers), `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`.
- **Single-hash sidecar guarantee**: Build `cq-sentinel` once per target and pass the exact binary to `tauri-apps/tauri-action` so CLI and CQ Studio never drift.
- **Linux packaging (`nfpm`)**: Single `packaging/linux/nfpm.yaml` producing `.deb` and `.rpm` with `60-cq-sdr.rules`, `cq-blacklist-rtl.conf`, `cq-sentinel.service`, and `postinst` reloading `udevadm`. Static APT repository hosted on `cqradio.dev`.
- **Package managers**: `pescrv/homebrew-tap` (CLI formula + `cq-studio` cask), Scoop bucket, Winget (`winget-releaser`).
- **Code signing**:
  - **Windows**: **SignPath Foundation** free OSS HSM certificate (requires OSI license, no commercial dual-licensing, public code-signing policy).
  - **macOS**: **Apple Developer Program ($99/year)** for `Developer ID Application` + `notarytool`.
  - **Supply chain**: `cargo-deny` (`deny.toml`), `SHA256SUMS`, `actions/attest-build-provenance`.
- **Two-tier CI**:
  - **Tier 1 (every PR, hosted runners)**: `fmt`, `clippy -D warnings`, `cargo test`, DCO check, `cargo-deny`, deterministic SigMF golden vectors.
  - **Tier 2 (nightly/pre-release, self-hosted HIL runner on RPi / Bazzite with Blog V4 — NEVER on external PRs)**: 10–30 min soak at `2.4 MSPS` asserting 0 dropped blocks, R828D HF upconverter sanity, gain sweep, and RSS cap.

---

## 6. Public Roadmap, Issues & Milestones

- Four quantitative milestones (`v0.1` Core RX CLI, `v0.2` Watch/MCP/Core Decoders, `v0.3` CQ Studio Drop-In, `v0.4` Native Weather Satellites & Signing).
- Structured YAML issue templates enforcing rigor (`hardware-bug.yml`, `decoder-issue.yml`, `bandplan-submission.yml`, `decoder-proposal.yml`).
- Cultural labels: `hw/rtlsdr-v4`, `hw/pluto`, `hw/hackrf`, `dsp/dropouts`, `dsp/decoder`, `mcp`, `ui`, `packaging`, `needs-sigmf`, `good-first-bandplan`.

---

## 7. Web Presence & Documentation (`cqradio.dev`)

- Anti-SaaS engineering aesthetic modeled on `ghostty.org`, `docs.astral.sh/uv`, and `zed.dev`: crisp typography, zero purple AI gradients, zero pricing table on launch day.
- Hosted on Cloudflare Pages (Astro Starlight or ultra-light static build, $0 hosting).
- Above the fold: one factual sentence, real terminal + real `EA4JGC` waterfall capture, 1-line install/download, verified metrics strip (`~15 MB · 0 external deps · 0 dropouts · FT8 -19.0 dB`), honest hardware support matrix, and reproducible benchmark page.

---

## 8. Community Launch Playbooks

| Channel | Core Angle | Proof Shown |
| :--- | :--- | :--- |
| **`r/RTLSDR` & `r/SDR`** | Tired of chaining `sdrpp` + `ffmpeg` + `satdump` + Python on Pi/Linux → built one 15 MB Rust binary. | Real antenna photo/capture + dB table vs reference tools + SigMF download links. |
| **`r/amateurradio`** | Ham to hams, signed **`73 de EA4JGC`**. | 8× parallel 2m repeaters, APRS RX-only iGate, FT8 -19 dB, ADIF, headless Pi. Zero AI focus. |
| **`Show HN`** | Systems engineering constraints & single binary architecture. | Lock-free ring buffer, `DeviceArbiter`, clean-room decoders, native RX-only MCP. |
| **`RTL-SDR.com`** | Concise editorial note once `v0.1`/`v0.2` is signed and polished. | Plug-and-play Blog V4 (R828D + HF) across Linux/Pi/macOS/Windows. |
| **`mastodon.radio` & X** | Short 20–30 s real-hardware clips (*build-in-public* only once motor runs). | Plug in V4 → `doctor` → live waterfall → real APRS/FT8 decode → local MCP query. |
| **URE / EA community** | Spanish introduction from `EA4JGC`. | Real EA repeater tests (`ED5YAQ` R7), Meteor passes over Spain, CNAF bandplan feedback. |
| **YouTube Ham** | 1-to-1 pitch after signed installers (`v0.2+`). | Tailored angle per creator (autonomous Pi station / zero-DLL Blog V4). |

**Never say**: *"AI-powered SDR"*, *"RF AI Copilot"*, *"built with AI in a weekend"*, *"kills/replaces SDR++/SatDump/WSJT-X"*, never show Sandbox waterfalls as real RF, never lead with gamification/XP, never beg for stars or push subscriptions on launch day. Always thank upstream giants explicitly.

---

## 9. Radical Credibility Plan (Killing the *"Another Vibe-Coded SDR App"* Stigma)

1. Remove gamification/XP and AI-hype copy from the core product hero. Frame MCP honestly as deterministic RX-only RPC (lineage of `rigctld` / Hamlib).
2. Publish reproducible `benchmarks/` with downloadable SigMF fixtures comparing directly against:
   - **`WSJT-X` (`jt9`)** for FT8 (`-15 / -18 / -19 / -21 dB`, AWGN + Watterson fading)
   - **`Dire Wolf`** on the classic **WA8LMF TNC Test CD** for 1200 AFSK APRS
   - **`readsb` / `dump1090`** for ADS-B valid CRC frames/min
   - **`SatDump`** side-by-side Meteor-M2 LRPT / NOAA APT images on identical real IQ
   - **60-min @ 2.4 MSPS** Blog V4 USB soak (`0 dropped blocks`, RSS, CPU%)
3. Publish real, dated, verifiable captures from **`EA4JGC` (`IM99UF`)** alongside the nightly HIL CI status badge.
4. Maintain an honest **"What does NOT work yet"** matrix (untested SDRs clearly flagged).
5. Publish two concise technical notes in `docs/architecture/` explaining the lock-free IQ ring buffer and `DeviceArbiter` lease model.

---

## 10. Non-Intrusive Sustainability Ladder

**Inviolable rule**: Core DSP, decoders, multi-VFO, CLI, and local MCP remain **100% free, open source, account-free, and zero-telemetry forever**.

1. **Horizon 1 (Day 1 – Month 6)**: **GitHub Sponsors / Open Collective** with concrete hardware/infra goals (e.g., `$99/yr Apple Developer ID`, acquiring Airspy HF+ / SDRplay for the HIL CI runner).
2. **Horizon 2 (Month 6 – Year 1)**:
   - Native mobile companion app (iOS/Android Thin-Stream client) — fair one-time purchase (€9–15) or bundled with Relay.
   - Optional **CQ Relay / Sync** (~€5–8/month) — encrypted sync for bookmarks/stations/ADIF logs + zero-config remote relay & push alerts (self-hosted Tailscale + webhooks remain free forever).
   - Curated hardware / pre-flashed RPi SD images & ham-shop bundles (free official OS image always available).
3. **Horizon 3 (Year 1+)**: B2B engineering support, custom decoders, university/maritime/UAV/CubeSat ground-station integrations. *(Note: separate commercial OEM relicensing is only ever possible on non-GPL-linked clean-room builds with explicit author ownership; DCO remains default while SignPath OSS is active.)*
