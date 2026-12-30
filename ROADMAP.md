# Roadmap

CQ ships in vertical slices with explicit quantitative gates. No phase is marked done on synthetic demos alone.

## Milestones

### Current status (2026-12-27)

Full table: [README](README.md#current-status); on-air results: [RF verification](docs/RF_VERIFICATION.md). The [audit](docs/qa/WAVE_1_31_AUDIT.md) describes the earlier commit `89fced2`. GitHub Actions is disabled (private-repo billing limit), so checks run locally.

| Phase | State | What is there / what is missing |
| :--- | :--- | :--- |
| Phase 0 foundations | **Works** | Workspace, licences, simulator, `doctor` |
| `v0.1` core RX | **Partial** | `spectrum`, `scan`, `record`, `tune` and `watch` work on received samples. A 4.5 h `serve` run on the dongle through `rtl_tcp` dropped no blocks. Native USB is written but not tried on a dongle |
| `v0.2` watch, decoders, MCP | **Partial** | ADS-B works on air; APRS, AIS, FT8 and others on generated signals. `mcp` is a client of `serve`, also over authenticated HTTP. History, sweep and fixed window are tested on the simulator or a fake `rtl_tcp`. No HTTPS publication, no real Claude app, no closed beta |
| `v0.3` CQ Studio | **Partial** | Web UI with waterfall, audio, decoders, pictures and satellite passes. Desktop bundle pending |
| `v0.4` satellites, packaging | **Partial** | Meteor pictures from recordings of one satellite, none from a live pass; APT not tried on a real pass; no releases |

### Feature Freeze & Public Launch Gate (2026-12-30)

Before adding more decoders, new hardware drivers, or Studio UX features, CQ is in a **feature freeze** to ship a focused, rock-solid public `v0.1` / `v0.2` preview.

**In scope (launch blockers):**
1. ✅ Fix the 3 remaining real-world code defects: `aprs` inheriting `Radio` VFO offset in `serve`, NFM WAV clipping on noise, and CTCSS false-triggering/latching. *(Verified on Bazzite `rtlsdr://0`: `clipped=0`, `ctcssHz: null`, SigMF `core:hw` & `core:datetime` populated.)*
2. ✅ Core RX & 24/7 stability on Tier 1 hardware (RTL-SDR via `rtl_tcp` and native `rtlsdr://`), including one real unplug/reconnect recovery test on Blog V4 *(verified 2026-12-30 on Bazzite `rtlsdr://0`: USB `Dev 022` → `Dev 023`, same PID stayed `active`, `0` dropped blocks, 45 real ADS-B frames in 3 s after replug)*.
3. Independently verified / real-RF hero decoders only: **ADS-B**, **FT8**, **APRS**, **LoRa** (SF7/125 & SF11/250), and **Meteor-M LRPT** (72k).
4. ✅ `serve` + `mcp` (stdio and authenticated `--http`) + `sentinel` verified end-to-end on a real dongle *(verified 2026-12-30 on Bazzite `rtlsdr://0`: `rf_status_and_hardware` + `rf_decode adsb` returned 12 real frames in 3 s, 0 dropped blocks; real Claude app client pending HTTPS publication)*.
5. Reproducible `benchmarks/` commands/fixtures (`validate_harness.py` 4/4 PASS), honest 3-tier `README.md` status matrix, and 1-command Linux install (`.deb`/`.rpm` or release binary with `SHA256SUMS`).
6. ✅ **CQ Studio Pro/Simple mode + mobile/tablet Settings**: desktop and smaller-screen (mobile/tablet) layouts expose **Settings** (including Theme/Light mode & Diagnostics) and responsive Pro workspaces (`FullDecoders`, `FullMap`, `FullHistory`).
7. **Clean git history & publish `pescrv/cq`** (final step, after items 1–6 pass): strip AI `Co-Authored-By:` trailers (and decide whether to normalize `T3 Code` author) + remove private homelab docs once via `git filter-repo` before flipping `pescrv/cq` to public and re-enabling `ci.yml`. Keep `pescrv/cq` for now (org transfer can happen later with permanent redirects).

**Frozen until after public launch (track as GitHub Issues / post-launch roadmap):**
- New decoders (radiosondes, VDL2, RDS, DAB, TETRA, digital voice, cellular, `rtl_433`, etc.).
- New hardware drivers (`libhackrf`, `libairspy`, `libairspyhf`, PlutoSDR, SpyServer, SoapySDR).
- Additional CQ Studio UX backlog beyond already-shipped components (WebUSB mode, native Tauri desktop bundle).
- Non-essential CLI/format polish (`scan --band`, `sat predict`, `bench`, OGG/Opus, built-in TLS for `mcp --http`).
- Pi 3B+ decoder tuning beyond baseline measurement (document supported Pi tier honestly).

**Public launch exit gate:** Open the repository publicly once items 1–6 pass and item 7 (history cleanup) completes cleanly.

### Phase 0 — Foundations, Golden Oracle & CI (`v0.0.1`, Complete)
- 6-crate Rust workspace (`cq-protocol`, `cq-dsp`, `cq-hw`, `cq-decoders`, `cq-engine`, `cq-sentinel`).
- Licenses (`AGPL-3.0-or-later` + `cq-protocol` `MIT OR Apache-2.0`), `TRADEMARK.md`, `GOVERNANCE.md`, `AI_POLICY.md`, `SECURITY.md`, `VOUCHED.td`, DCO CI, `cargo-deny`.
- Hardware-free `SimDevice`, `DeviceArbiter` lease/VfoSlice invariants, ITU regional `TxSafetyInterlock`, and `cq-sentinel doctor --json`.

### `v0.1` — Core RX & Zero-Dropout CLI (Phase 1)
- Static `rtl-sdr-blog` + `libusb-1.0` behind `hw-rtlsdr-c` (Blog V4 R828D plug-and-play, no `LD_PRELOAD`).
- Lock-free 64B-aligned `IqBlock` pool + `rtrb` SPSC pipeline (zero-alloc test in CI).
- `rustfft` spectrum/waterfall, `pulp` SIMD half-band ×2 decimation, Farrow fractional resampler with PI clock-drift loop.
- NFM (+CTCSS/squelch/wideband burst rejection), WFM, AM/SAM, SSB, CW, Wiener DNR, WAV/OGG-Opus output (no `ffmpeg`).
- Parallel multi-VFO capture (e.g., 8× 2m FM repeaters from one LO), SGP4 + sub-Hz Doppler, `watch` daemon.
- **Gate**: 60 minutes continuous at `2.048 MSPS` on real RTL-SDR Blog V4 with **0 dropped blocks**, fully replacing legacy Python/SSH/Podman cron scripts.

### `v0.2` — Autonomous Watch, Core Decoders & Native MCP (Phase 2)
- **Goal (comes before the closed beta)**: a 24/7 sentinel on a Raspberry Pi that you can ask through Claude ("is any ham on the air right now?", "show me the last Meteor picture") and, optionally, open in CQ Studio from a Mac or iPhone browser with nothing else to install. MCP covers both the sentinel and Studio.
  1. `serve` is the only owner of the receiver. Studio and MCP are its clients; `mcp` queries the running daemon instead of opening the device itself (done; [details](docs/guides/mcp-safety.md#where-mcp-gets-its-receiver)).
  2. Events and short history: decoded messages, detected signals (frequency, strength, duration) and pictures are emitted as events; CQ keeps a short history and the last picture with their time (done; messages and pictures covered by tests only, [details](docs/guides/mcp-safety.md#history)).
  3. Two levels of watching with one dongle: a continuous sweep that maps activity over a chosen range (short transmissions can be missed), and a fixed ~2.4 MHz window that reports every signal on any of its channels. Retuning between them, including for satellite passes, is a primitive that the caller drives (done with a mock `rtl_tcp`, not tried on a dongle; [details](docs/guides/mcp-safety.md#two-levels-of-watching)).
  - **Scope**: CQ provides the primitives (tune, detect, decode, expose by CLI, API and MCP). Alert rules, summaries and notifications (Telegram, Home Assistant and the like) are built on top, outside CQ.
  4. MCP, sentinel: recent activity, latest picture, status. Answers state what was being listened to and when; silence on a band that was not monitored is not reported as no activity (done on the simulator).
  5. MCP, Studio: tune, change mode and settings, switch activity, start and stop recordings. The open UI reflects each change. Receive only (done on the simulator).
  6. Secure remote access (`serve` access control and [MCP over authenticated HTTP](docs/guides/mcp-safety.md#mcp-over-http) are done; publishing it over HTTPS is not, and no Claude app has been tried against it). The Claude iOS app needs the MCP server reachable over authenticated HTTPS from the internet; a Tailscale-only address is not enough.
  - **Done when**: both example questions, plus a retune of an open Studio, work from a phone and are answered correctly for one week.
- `cq-protocol` Bridge WS compatibility (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`, `41` RPCs), Thin-Stream (80–300 KB/s LAN/Tailscale), and `rigctl` TCP (:4532).
- SigMF v1.0.0 streaming + pre-trigger Instant Replay (15–60 s).
- `cq-sentinel mcp` native stdio/HTTP server (curated RX-only tools, async `JobId`, ~4 KB response cap).
- First wave of clean-room decoders verified against golden oracle (ADS-B, APRS, CW, FT8/FT4, POCSAG, AIS, ACARS).
- **Access control for `serve`** (done): `Origin` allowlist, loopback `Host` check, and a token (`CQ_SERVE_TOKEN`) required for non-loopback binds ([details](docs/guides/remote-pi-thin-stream.md#access-control)). Item 6 above is still open: HTTPS in front of `mcp --http` and a real client.
- **Gate**: Closed beta with 10–20 real hams across Linux/RPi/macOS/Windows; reproducible `benchmarks/` published vs `WSJT-X`, `Dire Wolf` (WA8LMF TNC Test CD), and `readsb`/`dump1090`.

### `v0.3` — CQ Studio Desktop Drop-In (Phase 3)
- Wire Tauri v2 + React 19 **CQ Studio** to `cq-sentinel serve` as its single sidecar.
- Eliminate `sdrpp --studio-headless` (OpenGL/GLFW/ImGui + 30 plugins) and Node.js `mcp_sdrstudio`.
- Complete hardware drivers: `libhackrf`, `libairspy`, `libairspyhf`, pure Rust PlutoSDR TCP `iiod` + AD9361 FIR, `spyserver`, runtime `dlopen` `libSoapySDR`.
- **CQ Studio UX backlog (planned)**:
  - Interactive geographic map (ADS-B / AIS / APRS tracks beyond the polar radar view).
  - Internationalization (`i18n`, `en` / `es`).
  - First-launch setup modal (`FirstLaunchModal`, device selection / quick connection).
  - Direct browser **WebUSB** RTL-SDR mode (optional client-side RX without local `cq-sentinel`).
  - *(Lower priority)* Gamepad tuning/HUD support and simplified touchscreen layout.
- **Gate**: Full 100% parity on `rf_decoder_verify` golden suite (**0.0 dB regression**).

### `v0.4` — Native Weather Satellites & Packaging Polish (Phase 4–5)
- **Meteor picture quality** (in `decode --image-dir`; not in the live `SIMG` stream):
  1. Done: 221 composite (channel 2 as red and green, channel 1 as blue) with automatic contrast.
  2. Done: geometric correction for Earth curvature.
  3. Done: borders and coastlines overlay from the TLE and the time of the pass (`--tle`). The imager's angles are fitted on one N2-4 pass; other passes and N2-3 are not checked.
- Native NOAA APT -> PNG (zero Python/PIL).
- Native Meteor-M2 LRPT (OQPSK 72k/80k → Viterbi K=7 → RS(255,223) → CCSDS CADU → MSU-MR JPEG/MCU → geometric correction → PNG + live `SIMG` streaming).
- **Gate**: ≥95% CADU count parity vs SatDump across ≥5 real Meteor-M2 3/4 passes.
- Releases: unsigned/ad-hoc macOS builds for now (no Apple Developer ID), SignPath Foundation (Windows), `nfpm` `.deb`/`.rpm` + APT repo on `cqradio.dev`, Homebrew tap, Scoop, Winget, Tier 2 HIL nightly CI runner.

### Backlog — recordings, display and weak signals (added 2026-12-28)

Not assigned to a release. All four are done on recordings and synthetic signals, none tried on the radio: capture times; dBFS axis and bin width; replay of public recordings ([results](docs/qa/REAL_RECORDINGS.md)); `cq-sentinel weak` (command line only).

1. **Capture time in SigMF recordings** (defect): write `core:datetime` in every capture segment. `SigMfSink` passes none today, while `decode` reads it as the start time, so decoding CQ's own recordings gives relative times and the Meteor map overlay (`--tle`) has no pass time. Set `core:hw` on every recording path too. Found by reading the code, not yet reproduced.
2. **Waterfall and spectrum scale** (Studio): label the level axis in dBFS and show the FFT bin width in Hz.
3. **Demo from real recordings**: public off-air recordings to replay in Studio and to check decoders, since `sim` sends nothing they can read. Each needs a licence that allows reuse, with author and licence credited; a recording CQ cannot decode (e.g. a Voyager 1 carrier) is shown as spectrum only.
4. **Weak signals** (exploratory): long spectrum averaging with drift compensation, to tell a very weak signal from nothing received.

### Backlog — decoder performance on Raspberry Pi 3B+ (added 2026-12-29)

Not assigned to a release. Not started. Make the `cq-sentinel` decoders run live on a Raspberry Pi 3B+ (Cortex-A53, 1 GB).

1. **Measure on the Pi**: run `scripts/measure_cpu.py` on a 3B+. All Pi figures in [CPU cost](docs/guides/cpu-cost.md) are estimates, and none covers the 3B+.
2. **ADS-B first** (the most expensive one, not expected to keep up even on a Pi 4): profile it. From reading `adsb.rs`, not profiled: it resamples to 8 MSPS and runs `f64` preamble sums at every position. Candidates: reject earlier, `f32` or integers, work at 2–2.4 MSPS.
3. **Then the rest by measured cost**: Meteor LRPT, FT4, LoRa, FT8.
- **Done when**: each decoder keeps up live on a 3B+ with `droppedBlocks` at 0, or is documented as not supported there; no fewer messages decoded from the same recordings than before.

### Backlog — on-air receiver & decoder defects (added 2026-12-29)

Not assigned to a release. Not started. Reproduced live on Bazzite (`RTL-SDR Blog V4`, `rtlsdr://0`, `cq-sentinel serve` / `tune`) during the 2026-12-29 R70 / APRS session.

1. **`aprs` decoder inherits `Radio` VFO offset in `serve`** (defect): when `centerFreq` was tuned to `144.800 MHz` while the `Radio` VFO still had `offset: -512000 Hz`, enabling `aprs` set its channel to `144.288 MHz` (512 kHz off) instead of `144.800 MHz`. Fixed-channel decoders should bind to their configured/default frequency (or explicitly clear/ignore unrelated VFO offsets).
2. **NFM WAV clipping on noise (`tune --mode nfm`)** (defect): off-carrier noise saturates the output WAV (`5.0%` clipped at `gain=28.0`, `rms=0.4513`; `2.5–3.1%` at `gain=49.6` vs `0.32%` during an active R70 QSO). Needs headroom scaling and/or optional squelch gating.
3. **CTCSS detector instability on voice/noise (`tune --mode nfm`)** (defect): reported `186.2`, `250.3`, `118.8`, `131.8`, `177.3`, and `206.5 Hz` across consecutive captures on `438.650 MHz`. Needs tighter tone persistence and SNR gating against adjacent sub-audible bins.
- **Done when**: enabling `aprs` (and other fixed-frequency decoders) in `serve` always tunes the decoder to its nominal frequency regardless of prior `Radio` VFO offset (covered by a unit/integration test); NFM off-carrier noise WAVs do not hard-clip; CTCSS stays quiet on voice/noise without a stable sub-audible tone.

## Explicit Non-Goals

- **Not a GNU Radio replacement**: CQ is an opinionated receiver/workstation/CLI, not an arbitrary visual flowgraph IDE.
- **No silent or unrestricted RF transmission**: TX is loopback-first for automation, strictly gated by `TxSafetyInterlock` ITU allocations, TOT, and 500 ms dead-man's switch. Never a jammer or unlicensed transmitter.
- **No mandatory accounts, cloud lock-in, or telemetry**: Core DSP, decoders, multi-VFO, CLI, and local MCP run fully offline forever.
- **No unverified hardware claims or fake waterfall screenshots**: Support tables list only hardware tested on real devices.
- **No gamification / XP bars / AI-hype branding** in the core product hero.
