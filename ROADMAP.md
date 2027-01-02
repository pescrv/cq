# Roadmap

CQ ships in vertical slices with explicit quantitative gates. No phase is marked done on synthetic demos alone.

## Milestones

### Current status (2027-01-02)

Public alpha. The latest release is [`v0.1.0-alpha.2`](https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.2): static Linux binaries (x86_64, aarch64, and 32-bit ARM with an `armhf` `.deb`), macOS (unsigned) and Windows (unsigned) archives, `.deb`/`.rpm` packages and `SHA256SUMS`. CI runs on GitHub Actions. Details per capability: [README](README.md#verification-status).

| Phase | State | What is there / what is missing |
| :--- | :--- | :--- |
| Phase 0 foundations | **Works** | Workspace, licences, simulator, `doctor`, CI |
| `v0.1` core RX | **Partial** | Works on received samples, over `rtl_tcp` and native `rtlsdr://`, including a USB unplug/replug on a Blog V4 and a 4.5 h `serve` run with no dropped blocks. The 60-minute gate below has no published result on native USB |
| `v0.2` watch, decoders, MCP | **Partial** | `serve` with `mcp` (stdio and authenticated HTTP) checked on a dongle. ADS-B works on air; other decoders have less evidence (off-air recordings or generated signals for most). No HTTPS publication of MCP, no test with a Claude app, no closed beta |
| `v0.3` CQ Studio | **Partial** | Web UI (Full, Simple, Field) with map, satellite passes, English and Spanish. Running it needs Node and a clone of the repository. The Tauri desktop app is in development and is in no release |
| `v0.4` satellites, packaging | **Partial** | Meteor pictures from off-air recordings, none from a live pass. Release archives and packages exist; no APT repository or package-manager listings, no code signing |

Raspberry Pi: the `armhf` release binary runs on a Pi 3B, but ADS-B decoding there is slower than real time (4 s of IQ took 16 s, with other services running). The `arm64` binary has not been tried on a Pi.

### Deferred

Not assigned to a release:
- New decoders (radiosondes, VDL2, RDS, DAB, TETRA, digital voice other than DMR data, cellular, `rtl_433`).
- HackRF and Airspy from `cq-sentinel`; physical tests of PlutoSDR, SpyServer and SoapySDR.
- Direct browser WebUSB mode.
- `scan --band`, OGG/Opus output, built-in TLS for `mcp --http`.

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
- **CQ Studio UX**: the map (ADS-B / AIS / APRS tracks), `en` / `es`, the first-launch dialog, gamepad and touch layouts are in the web UI. WebUSB is deferred.
- **Gate**: Full 100% parity on `rf_decoder_verify` golden suite (**0.0 dB regression**).

### `v0.4` — Native Weather Satellites & Packaging Polish (Phase 4–5)
- **Meteor picture quality** (in `decode --image-dir`; not in the live `SIMG` stream):
  1. Done: 221 composite (channel 2 as red and green, channel 1 as blue) with automatic contrast.
  2. Done: geometric correction for Earth curvature.
  3. Done: borders and coastlines overlay from the TLE and the time of the pass (`--tle`). The imager's angles are fitted on one N2-4 pass; other passes and N2-3 are not checked.
- Native NOAA APT -> PNG (zero Python/PIL).
- Native Meteor-M2 LRPT (OQPSK 72k/80k → Viterbi K=7 → RS(255,223) → CCSDS CADU → MSU-MR JPEG/MCU → geometric correction → PNG + live `SIMG` streaming).
- **Gate**: ≥95% CADU count parity vs SatDump across ≥5 real Meteor-M2 3/4 passes.
- Releases: GitHub Releases with archives, `.deb`/`.rpm` and `SHA256SUMS` (done). Pending: APT repository on `cqradio.app`, Homebrew tap, Scoop, Winget, code signing (SignPath Foundation for Windows; macOS stays unsigned for now) and the Tier 2 HIL nightly runner.

### Backlog — recordings, display and weak signals (added 2026-12-28)

Not assigned to a release. All four are done: capture times (also checked on a dongle); dBFS axis and bin width; replay of public recordings ([results](docs/qa/REAL_RECORDINGS.md)); `cq-sentinel weak` (command line only, not tried on the radio).

1. **Capture time in SigMF recordings**: `record` writes `core:datetime` and `core:hw`.
2. **Waterfall and spectrum scale** (Studio): label the level axis in dBFS and show the FFT bin width in Hz.
3. **Demo from real recordings**: public off-air recordings to replay in Studio and to check decoders, since `sim` sends nothing they can read. Each needs a licence that allows reuse, with author and licence credited; a recording CQ cannot decode (e.g. a Voyager 1 carrier) is shown as spectrum only.
4. **Weak signals** (exploratory): long spectrum averaging with drift compensation, to tell a very weak signal from nothing received.

### Backlog — decoder performance on Raspberry Pi 3B+ (added 2026-12-29)

Not assigned to a release. Make the `cq-sentinel` decoders run live on a Raspberry Pi 3B+ (Cortex-A53, 1 GB).

1. **Measure on the Pi** (open): run `scripts/measure_cpu.py` on a 3B+. The only measurement so far is the ADS-B one on a 3B above; the other Pi figures in [CPU cost](docs/guides/cpu-cost.md) are estimates.
2. **ADS-B** (partly done): its CPU cost fell to about a third on an aarch64 server, with no fewer frames decoded. Still slower than real time on a Pi 3B.
3. **Other decoders** (partly done): Meteor LRPT, FT4, LoRa and FT8 made cheaper, measured on the server only.
- **Done when**: each decoder keeps up live on a 3B+ with `droppedBlocks` at 0, or is documented as not supported there; no fewer messages decoded from the same recordings than before.

### Backlog — on-air receiver & decoder defects (added 2026-12-29)

Fixed, and checked on a Blog V4 over native `rtlsdr://`: `aprs` no longer inherits the `Radio` VFO offset in `serve`, NFM WAV output no longer hard-clips on off-carrier noise, and CTCSS stays quiet on voice and noise.

## Explicit Non-Goals

- **Not a GNU Radio replacement**: CQ is an opinionated receiver/workstation/CLI, not an arbitrary visual flowgraph IDE.
- **No silent or unrestricted RF transmission**: TX is loopback-first for automation, strictly gated by `TxSafetyInterlock` ITU allocations, TOT, and 500 ms dead-man's switch. Never a jammer or unlicensed transmitter.
- **No mandatory accounts, cloud lock-in, or telemetry**: Core DSP, decoders, multi-VFO, CLI, and local MCP run fully offline forever.
- **No unverified hardware claims or fake waterfall screenshots**: Support tables list only hardware tested on real devices.
- **No gamification / XP bars / AI-hype branding** in the core product hero.
