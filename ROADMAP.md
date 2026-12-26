# Roadmap

CQ ships in vertical slices with explicit quantitative gates. No phase is marked done on synthetic demos alone.

## Milestones

### Wave 12–30 Status (Current — `353` Rust Workspace Tests + `153` Studio Tests = `506` Passing)
- **Local CI (`B-06`)**: GitHub Actions CI is currently disabled due to a private-repo billing limit; all checks (`fmt`, `clippy -D warnings`, `cargo test --workspace`, `apps/cq-studio` `npm test`/`build`) run locally on `oracle-server` before push. Latest verified `main` (`8011d33`): **`353` Rust workspace tests passing, `0` failed** (`cq-decoders` 53 [31 unit + 22 `rf_verification`], `cq-dsp` 44 [42 unit + 2 `zero_alloc`: `hot_path_dsp_performs_zero_heap_allocations` + `hot_path_dsp_non_finite_and_single_sample_zero_alloc`], `cq-engine` 66 [47 unit + 4 `multi_sdr_engine` + 15 `sigmf_watch_tx_e2e`], `cq-hw` 46, `cq-protocol` 53, `cq-sentinel` 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]) + **`153` CQ Studio tests (`node:test`, 48 suites)** = **`506` passing, `0` failed**.
- **Wave 30 Live DSP Metrics, Source Swap & Waterfall Freeze/FPS**:
  - **W30-1 (`8011d33`)**: Hardened `cq-sentinel serve` live DSP metrics, source swap, and streaming lifecycle: real `SmtrFrame.clip_ratio`, real `SconFrame.snr_db`, `fft_window` respected, `ServeState::set_source()` lease handoff, and live Bazzite OTA WS E2E proof (`RTL-SDR Blog V4` → `rtl_tcp` → `cq-sentinel serve` → all 5 canonical binary frames; `cq-sentinel` 88 → 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]).
  - **W30-2 (`85f7685`)**: Added waterfall Freeze/Resume, Clear, and rolling FPS readout to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 153 `node:test` tests, 48 suites).
- **Wave 29 Live Real-RF Streaming in `serve` & Studio SMeter/Step Presets**:
  - **W29-1 (`935caea`)**: Wired `--device <URI> --freq <HZ> --rate <HZ>` into `cq-sentinel serve`, unlocking live real-RF streaming (`rtl_tcp://`, `pluto://`, `spyserver://`, `sigmf://`) directly to CQ Studio Web/Desktop (`cq-sentinel` 83 → 88 [50 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 20 `integration`]).
  - **W29-2 (`423e8ef`)**: Added `SMeter` peak-hold/decay profiles (`Fast`/`Medium`/`Slow` + `Reset`) and VFO tuning step presets (`1 kHz`–`1 MHz`) to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 143 `node:test` tests, 46 suites).
- **Wave 28 `cq-protocol` Hardening Sweep Complete & Studio Diagnostics**:
  - **W28-1 (`175ff01`)**: Completed the full 6-crate Rust hardening sweep in `crates/cq-protocol/` (`checked_add`/`checked_mul`, `decode_strict`/`validate`, `rigctl` float-to-`u64` & arg-count guards, MCP compact JSON budget fallback, RPC overflow/non-finite bounds, `MIT OR Apache-2.0` clean; `cq-protocol` 41 → 53).
  - **W28-2 (`46a1570`)**: Added secret-free `sessionDiagnostics.ts` snapshot & `DiagnosticsBar` copy-to-clipboard to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 132 `node:test` tests, 42 suites).
- **Wave 27 `cq-engine` Hardening & Studio Waterfall Presets**:
  - **W27-1 (`9edeafe`)**: `cq-engine` arbiter, channelizer, watch, and TX invariant hardening: `DeviceArbiter` slice cap (`128`) & `DeviceRxOnly`, `MultiVfoChannelizer` fail-closed squelch & discontinuity reset, `TxPipeline::arm()` `AlreadyTransmitting` & `rx_only` rejection, bounded `MemoryEventLog` (`1024`) & `reconcile_active_lease()` (`cq-engine` 59 → 66).
  - **W27-2 (`20977e2`)**: Added waterfall colormaps (`turbo`/`viridis`/`classic`/`grayscale`) & dynamic-range presets with safe `localStorage` persistence to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 125 `node:test` tests, 39 suites).
- **Wave 26 `cq-dsp` Hardening & Studio `SIMG` History**:
  - **W26-1 (`6d39861`)**: `cq-dsp` numerical stability & `f64` accumulator hardening across 10 files (FFT/DNR pre-scaling, `BiquadLpf` low-`sr` stability, `HalfBandStage::fallback_f64`, `f32::MAX` & subnormal stress verified in `zero_alloc.rs`; `cq-dsp` 40 → 44).
  - **W26-2 (`c5422f5`)**: Added bounded in-memory `SIMG` capture history & preview strip with max item/byte budgets to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 115 `node:test` tests, 36 suites).
- **Wave 25 Decoder RF Hardening & Studio Filters**:
  - **W25-1 (`234d3f2`)**: Hardened 11 `cq-decoders` modules against real-world RF edge cases (fixed `adsb` `cpr_nl`/`cpr_mod` clamps & 4,096-ICAO cap, `ais` `decode_six_bit_string` loop bound, `aprs` `f64` running sums & AX.25 address termination, `ft8_common` `igrid4 < MAX_GRID4` & 16 MS resampler cap, `acars`/`cw` overflow-safe averages; `cq-decoders` 48 → 53).
  - **W25-2 (`cbbc3b0`)**: Added `DecoderPanel` search, decoder filter chips, clear action, count badge, and narrow-viewport responsive polish to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 100 `node:test` tests, 32 suites).
- **Wave 24 `serve` Hardening & Studio Health UX**:
  - **W24-1 (`cbab25e`)**: Hardened `cq-sentinel serve` with `ServeState.source: Box<dyn SdrBackend>`, fallible reads emitting structured `source.error` WS events, per-client `ClientThinStream` isolation, WS handshake/write and `rigctl` timeouts + `TCP_NODELAY`, and `rigctl` split/partial/burst hardening (`cq-sentinel` 77 → 83).
  - **W24-2 (`4af128b`)**: Added connection/latency health tiers, reconnect countdown, audio buffer/underrun status badge, and `SpectrumWaterfall` a11y (`aria-label`) + hover cursor readout to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 90 `node:test` tests, 29 suites).
- **Wave 23 `cq-hw` Hardening & Studio Bookmarks**:
  - **W23-1 (`0a40364`)**: Hardened `crates/cq-hw/` with shared `connect_tcp_with_timeout`, `DROP_SHUTDOWN_TIMEOUT`, clean `Drop` teardown on `rtl_tcp`/`pluto_iiod`/`spyserver`, `rtlsdr_c` gain-table snapping & rate/freq guards, and callback-queue poison/timeout fixes in `hackrf_c`/`airspy_c`/`airspyhf_c`/`soapy_dlopen` (`cq-hw` 39 → 46).
  - **W23-2 (`5407b12`)**: Added ITU Region 1 (ES) quick-jump bookmarks (`localStorage`-persisted) and keyboard shortcuts (`ArrowLeft`/`ArrowRight` + `Shift` 10×, `M` mute, `Escape`) to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 75 `node:test` tests, 23 suites).
- **Wave 21–22 Sentinel QA Matrix, Live Hub Subdomain & Studio UX**:
  - **W21-1 (`f71de3b`)**: Clean `BrokenPipe` exit `0` handling (no exit `101` panic when piping `--json | head`), `--rate` alias across `spectrum`/`tune`/`scan`/`decode`/`record`/`watch`, `--device` wired on `record` and `watch`, and 11-test `cli_qa_matrix.rs` (`cq-sentinel` → 77 tests).
  - **W21-2 (`23f499e`) & W22-2 (`953c5cf`)**: CQ Studio live at `https://cq-studio.pabloescriva.com` (`HTTP/2 200`), endpoint presets, `bridge.ping` RTT/throughput badges, `SIMG` PNG & `DecoderPanel` JSONL/CSV export (`apps/cq-studio` → 54 `node:test` tests).
  - **Real-RF HIL QA**: Bazzite RTL-SDR Blog V4 live OTA verified for FM/Auto-ID/ADS-B in [`docs/qa/BAZZITE_HIL_QA_REPORT.md`](docs/qa/BAZZITE_HIL_QA_REPORT.md). Meteor-M2 LRPT remains **Experimental** (synthetic tests only).
- **Wave 19 Wave 2 Decoder & Sentinel Hardening**:
  - **W19-1 (`bf42c29` → `cb8375a`)**: `crates/cq-decoders/` Wave 2 decoders (`dmr`, `lora`, `meteor_lrpt`, `vor`) non-finite, zero/sub-Nyquist sample-rate loop/blowup, and integer-overflow hardening (`cq-decoders` 45 → 48; all 22 `rf_verification` golden oracle tests preserved).
  - **W19-2 (`d57056c` → `ca918b6`)**: `crates/cq-sentinel/` `serve.rs`, `doctor.rs`, and `input.rs` hardening (RPC bounds, 256 KiB WS text limit, Thin-Stream empty-raw fix, client drop guards, IPv6 bracketing/zone IDs, dry-run `doctor --fix` messaging, WAV OOM caps, strict URI/port validation; `cq-sentinel` 59 → 66).
- **Wave 18 Sentinel & Studio Hardening**:
  - **W18-1 (`d03de98` → `59a8eac`)**: `crates/cq-sentinel/` bounded WS handshake & strict RFC 6455 frame validation (`ws.rs`), bounded MCP line reader with exact drain + `-32600`/`-32700` recovery & freq/span/angle bounds (`mcp.rs`), CLI zero-rate/invalid-range/sat-param validation (`cli_ops.rs`), bringing `cq-sentinel` from 53 → 59 tests.
  - **W18-2 (`69b3086` → `c251784`)**: `apps/cq-studio/` non-finite/zero-rate `SFFT`/`SAUD` guards, stale WS callback & double-disconnect protection, `send()` failure cleanup, truncated `tileToRgba` rejection, `DecoderPanel`/`SMeter`/`SpectrumWaterfall` & audio parameter sanitization, bringing Studio tests from 31 → 34.
- **Wave 17 Engine Arbiter & Decoder Hardening**:
  - **W17-2 (`65f33e5` → `37e9114`)**: `crates/cq-decoders/` Wave 1 decoders non-finite, zero/short-boundary, and malformed-input hardening across `acars`, `adsb`, `ais`, `aprs`, `cw`, `ft4`, `ft8`, `ft8_common`, `noaa_apt`, and `pocsag` (`cq-decoders` 43 → 45; all 22 `rf_verification` golden oracle tests preserved).
  - **W17-1 (`4d0b41b` → `4444209`)**: `crates/cq-engine/` `DeviceArbiter::acquire_lease` zero sample-rate rejection (`ArbiterError::InvalidSampleRate`), saturating `alloc_id`, and `within_usable_passband` zero-rate guard (`cq-engine` 45 → 50).
- **Wave 16b DSP & Hardware Edge-Case Hardening**:
  - **W16-2 (`a805876` → `b014a05`)**: `crates/cq-dsp/` non-finite, zero-sample-rate, overflow, and 1-sample boundary hardening while preserving zero-alloc (`cq-dsp` 36 → 40).
  - **W16-3 (`6d3ac9c` → `c38ac43`)**: `crates/cq-hw/` TX interlock and `SimDevice` non-finite/boundary edge-case hardening (`cq-hw` 31 → 34).
- **Wave 16a Protocol Overflow & Edge-Case Hardening**:
  - **W16-1 (`2058903` → `29f5a79`)**: Fixed `ThinStreamBudget` overflow, added `SaudFrame::encode` `checked_mul` guards, and added boundary/wraparound/RPC serde edge tests in `crates/cq-protocol/` (`cq-protocol` 26 → 41).
- **Wave 15 Studio Helper Tests, Engine Hardening & Docs Sync**:
  - **W15-1 (`43e74e9` → `f4b71bf`)**: Extracted pure signal, waterfall, `SIMG`, and audio helpers ([`signal.ts`](apps/cq-studio/src/lib/signal.ts), [`simgBuffer.ts`](apps/cq-studio/src/lib/simgBuffer.ts), [`audio.ts`](apps/cq-studio/src/lib/audio.ts)) with `16` unit tests in [`apps/cq-studio/tests/signal-helpers.test.mjs`](apps/cq-studio/tests/signal-helpers.test.mjs) (`apps/cq-studio` `npm test`: `15` → `31`, zero new npm deps).
  - **W15-2 (`4b6a3b1` → `2eabba1`)**: Synced test counts (`224` Rust + `15` Studio) and Bridge vector cross-references across READMEs and `ROADMAP.md`.
  - **W15-3 (`53ea2f5` → `91695be`)**: Hardened atomic TLE cache writes (`sgp4.rs`) and bandplan overflow/non-ASCII/NaN guards (`bandplan.rs`) in `crates/cq-engine/` (`cq-engine` 40 → 45: 27 unit + 4 `multi_sdr_engine` + 14 `sigmf_watch_tx_e2e`).
- **Wave 14 Studio Bridge WS Verification & Sentinel Hardening**:
  - **W14-1 (`8f66074` → `f69af4d`)**: Added `15/15` `apps/cq-studio` `npm test` Bridge WS binary frame parser & vector parity tests ([`apps/cq-studio/tests/bridge-protocol.test.mjs`](apps/cq-studio/tests/bridge-protocol.test.mjs), `node:test` + existing `esbuild`, zero new npm deps) and fixed the `decodeSimg` zero-pixel guard to match `cq-protocol`.
  - **W14-3 (`c0b5527` → `2dddb6e`)**: Hardened atomic `0o600` `session.json` lifecycle with stale-PID/FIFO guards and `rigctl` edge cases in `crates/cq-sentinel/` (`cq-sentinel` 48 → 53: 29 unit + 5 `bridge_vectors` + 2 `doctor_cli` + 17 `integration`).
- **Wave 13 Build Lockfile, Sentinel E2E & Operator Docs**:
  - **W13-1 (`699ef5d` → `8cd8ec0`)**: Committed `apps/cq-studio/package-lock.json` after clean `npx tsc --noEmit` and Vite build verification (`npm run build`). Native Tauri desktop bundling (`tauri:build`) and hardware-in-the-loop UI checks remain pending.
  - **W13-2 (`0af035f` → `b80a561`)**: Added multi-client `serve` E2E, Thin-Stream `SIMG` parity, and live-client shutdown tests in `crates/cq-sentinel/` (`cq-sentinel` 44 → 48: 24 unit + 5 `bridge_vectors` + 2 `doctor_cli` + 17 `integration`).
  - **W13-3 (`b51bb20` → `001e849`)**: Added the remote Raspberry Pi & Thin-Stream operator guide ([`docs/guides/remote-pi-thin-stream.md`](docs/guides/remote-pi-thin-stream.md)).
- **Wave 12 CQ Studio Scaffold & Sentinel Shutdown**:
  - **W12-1 (`e56e23c` → `f414885`)**: Scaffolded [`apps/cq-studio/`](apps/cq-studio/README.md) Tauri v2 + React 19 + TypeScript thin desktop client for `cq-sentinel serve` (loopback-only, RX-only, zero simulated/placeholder RF data).
  - **W12-2 (`5800234` → `09051ad`)**: Added graceful `serve` shutdown handle and `doctor --fix` safety tests in `crates/cq-sentinel/` (44 `cq-sentinel` tests).
  - **W12-3 (`98e0b21` → `07c65f2`)**: Synced Wave 11 docs across `README.md`, `ROADMAP.md`, `docs/RF_VERIFICATION.md`, and `docs/web/cqradio-app-deploy.md`.
  - **W12-4 (`4cd0749` → `dfff63e`)**: Added live CQ Studio UI components (`SpectrumWaterfall`, `SMeter`, `DecoderPanel`, `ProgressiveImagePanel` for `SIMG`, `VfoControls`, and `useAudioPlayer` hook).
- **Prior Wave 11 Sentinel Wiring & Hardware Protocol Hardening**:
  - **W11-1 (`8842fc6`)**: Wired embedded ITU bandplan registry and `TxPipeline` CW loopback into `cq-sentinel` (39 `cq-sentinel` tests).
  - **W11-2 (`95eca05`)**: Hardened `rtl_tcp`, `spyserver`, `pluto_iiod`, and `sigmf` protocol/framing edge cases in `crates/cq-hw/` (31 `cq-hw` tests).
- **Prior Wave 10 Bandplan Registry, TX Loopback Wiring & Auto-ID Integration**:
  - **W10-1 (`48407a7` → `c34eff1`)**: `crates/cq-engine/` embedded ITU bandplan registry (`bandplan.rs`, pure-Rust TOML subset parser, zero new deps) and `TxPipeline` loopback modulators wired to `cq_dsp::tx_mod` (40 `cq-engine` tests).
  - **W10-2 (`171775b` → `403afa7`)**: `crates/cq-sentinel/` wired deterministic `cq_dsp::auto_id` (`identify_with_spectrum`) into MCP `rf_identify_signal` / `rf_survey_band` and CLI `spectrum --json` / `scan --json` (36 `cq-sentinel` tests).
- **Wave 9 Auto-ID, Clean-Room TX Modulators & Exhaustive RPC Dispatch**:
  - **W9-1 (`8a21c41`)**: `crates/cq-dsp/` zero-alloc deterministic `auto_id` and clean-room `tx_mod` modulators covered by `zero_alloc.rs` (36 `cq-dsp` tests).
  - **W9-2 (`75e1e81`)**: `crates/cq-sentinel/` exhaustive compiler-enforced `41/41` `BridgeRpcCall` dispatch in `serve.rs` with RX-only default and loopback-only `TxSafetyInterlock` (`check_tx_loopback_ready` enforcement; 32 `cq-sentinel` tests at merge).
- **Prior Wave 8 Hardening & Edge-Case Tests**:
  - **W8-1 (`47348ef`)**: `cq-decoders` experimental oracle and edge-case tests (`rf_verification` expanded to 22 tests), plus LoRa chunked streaming and Meteor-M2 LRPT non-finite IQ handling fixes.
  - **W8-2 (`672a960`)**: `cq-sentinel` MCP JSON-RPC `-32600` (invalid request) and async job cancel-race fixes, plus CLI error and Thin-Stream edge-case tests (`cq-sentinel` expanded to 30 tests).
- **Prior Wave 7 Highlights**:
  - **W7-1 (`d217e3b`)**: `cq-engine` SigMF replay, watch preemption, and TX interlock edge-case tests (`crates/cq-engine/tests/sigmf_watch_tx_e2e.rs`, 34 `cq-engine` tests).
  - **W7-2 (`5651186`)**: `cq-dsp` & `cq-hw` edge-case and arbiter/framing invariant hardening (27 `cq-dsp` tests, 27 `cq-hw` tests).
- **Decoders**: Wave 1 synthetic oracle suite (ADS-B, APRS, AIS, ACARS, CW, POCSAG, FT8/FT4, NOAA APT) plus Wave 2 **Meteor-M2 LRPT** pipeline landed on `main`. Clean-room decoders **`dmr`**, **`lora`**, **`vor`**, and **`meteor-lrpt`** (added in Waves 2/5; edge-case hardened in Waves 6/8 with invalid-sync/corrupted-burst/CRC rejection, bounded finite SNR, noise/silence/non-finite input stability, and fixed-seed repeatability tests) remain **Experimental** (synthetic RF tests only; pending real RF capture / HIL validation under `B-03`).
- **Protocol & Sentinel**: Wave 6 aligned `cq-protocol` RPC documentation (`41` typed methods) and `ThinStreamConfig::is_within_budget` upper-bound semantics (`<= 300 KB/s`), and wired per-second Thin-Stream wire budget tracking (`refresh_thin_stream_window` / `encode_frame_with_budget`) into `cq-sentinel serve`.
- **Engine & CLI**: Multi-SDR integration tests and `cq-sentinel bench` CLI wiring landed on `main`.
- **Benchmarks harness**: Static validator (`benchmarks/validate_harness.py`) confirms `golden_manifest.json`, `results_schema.json`, executable shell scripts, `--help`, and `--dry-run` invariants without external RF binaries. Real comparisons against `jt9`, `direwolf`, `readsb`, and `satdump` remain gated on `B-03` pinned fixtures.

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
- `cq-protocol` Bridge WS compatibility (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`, `41` RPCs), Thin-Stream (80–300 KB/s LAN/Tailscale), and `rigctl` TCP (:4532).
- SigMF v1.0.0 streaming + pre-trigger Instant Replay (15–60 s).
- `cq-sentinel mcp` native stdio/HTTP server (12 curated RX-only tools, async `JobId`, ~4 KB response cap).
- First wave of clean-room decoders verified against golden oracle (ADS-B, APRS, CW, FT8/FT4, POCSAG, AIS, ACARS).
- **Gate**: Closed beta with 10–20 real hams across Linux/RPi/macOS/Windows; reproducible `benchmarks/` published vs `WSJT-X`, `Dire Wolf` (WA8LMF TNC Test CD), and `readsb`/`dump1090`.

### `v0.3` — CQ Studio Desktop Drop-In (Phase 3)
- Wire Tauri v2 + React 19 **CQ Studio** to `cq-sentinel serve` as its single sidecar.
- Eliminate `sdrpp --studio-headless` (OpenGL/GLFW/ImGui + 30 plugins) and Node.js `mcp_sdrstudio`.
- Complete hardware drivers: `libhackrf`, `libairspy`, `libairspyhf`, pure Rust PlutoSDR TCP `iiod` + AD9361 FIR, `spyserver`, runtime `dlopen` `libSoapySDR`.
- **Gate**: Full 100% parity on `rf_decoder_verify` golden suite (**0.0 dB regression**).

### `v0.4` — Native Weather Satellites & Packaging Polish (Phase 4–5)
- Native NOAA APT -> PNG (zero Python/PIL).
- Native Meteor-M2 LRPT (OQPSK 72k/80k → Viterbi K=7 → RS(255,223) → CCSDS CADU → MSU-MR JPEG/MCU → geometric correction → PNG + live `SIMG` streaming).
- **Gate**: ≥95% CADU count parity vs SatDump across ≥5 real Meteor-M2 3/4 passes.
- Signed releases: Apple Developer ID notarization, SignPath Foundation (Windows), `nfpm` `.deb`/`.rpm` + APT repo on `cqradio.dev`, Homebrew tap, Scoop, Winget, Tier 2 HIL nightly CI runner.

## Explicit Non-Goals

- **Not a GNU Radio replacement**: CQ is an opinionated receiver/workstation/CLI, not an arbitrary visual flowgraph IDE.
- **No silent or unrestricted RF transmission**: TX is loopback-first for automation, strictly gated by `TxSafetyInterlock` ITU allocations, TOT, and 500 ms dead-man's switch. Never a jammer or unlicensed transmitter.
- **No mandatory accounts, cloud lock-in, or telemetry**: Core DSP, decoders, multi-VFO, CLI, and local MCP run fully offline forever.
- **No unverified hardware claims or fake waterfall screenshots**: Support tables list only hardware tested on real devices.
- **No gamification / XP bars / AI-hype branding** in the core product hero.
