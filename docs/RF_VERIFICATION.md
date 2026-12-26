# RF Verification & Golden Oracle

CQ refuses to ship unverified DSP. Every decoder port and DSP optimization is gated by deterministic, reproducible benchmarks against industry reference tools.

## Current Verification Status (Waves 12–30)

- **Local CI (`B-06`)**: GitHub Actions CI is disabled due to a private-repo billing limit; all checks run locally on `oracle-server` before push. Latest verified `main` (`8011d33`): **`353` Rust workspace tests + `153` CQ Studio tests (`node:test`, 48 suites) = `506` passing, `0` failed** (`cq-decoders` 53 [31 unit + 22 `rf_verification`], `cq-dsp` 44 [42 unit + 2 `zero_alloc`: `hot_path_dsp_performs_zero_heap_allocations` + `hot_path_dsp_non_finite_and_single_sample_zero_alloc`], `cq-engine` 66 [47 unit + 4 `multi_sdr_engine` + 15 `sigmf_watch_tx_e2e`], `cq-hw` 46, `cq-protocol` 53, `cq-sentinel` 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]).
- **Wave 30 Highlights**:
  - **W30-1 (`8011d33`)**: Hardened `cq-sentinel serve` live DSP metrics, source swap, and streaming lifecycle: real `SmtrFrame.clip_ratio`, real `SconFrame.snr_db`, `fft_window` respected, `ServeState::set_source()` lease handoff, and live Bazzite OTA WS E2E proof (`RTL-SDR Blog V4` → `rtl_tcp` → `cq-sentinel serve` → all 5 canonical binary frames; `cq-sentinel` 88 → 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]).
  - **W30-2 (`85f7685`)**: Added waterfall Freeze/Resume, Clear, and rolling FPS readout to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 153 `node:test` tests, 48 suites).
- **Wave 29 Highlights**:
  - **W29-1 (`935caea`)**: Wired `--device <URI> --freq <HZ> --rate <HZ>` into `cq-sentinel serve`, unlocking live real-RF streaming (`rtl_tcp://`, `pluto://`, `spyserver://`, `sigmf://`) directly to CQ Studio Web/Desktop (`cq-sentinel` 83 → 88 [50 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 20 `integration`]).
  - **W29-2 (`423e8ef`)**: Added `SMeter` peak-hold/decay profiles (`Fast`/`Medium`/`Slow` + `Reset`) and VFO tuning step presets (`1 kHz`–`1 MHz`) to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 143 `node:test` tests, 46 suites).
- **Wave 28 Highlights**:
  - **W28-1 (`175ff01`)**: Completed the full 6-crate Rust hardening sweep in `crates/cq-protocol/` (`checked_add`/`checked_mul`, `decode_strict`/`validate`, `rigctl` float-to-`u64` & arg-count guards, MCP compact JSON budget fallback, RPC overflow/non-finite bounds, `MIT OR Apache-2.0` clean; `cq-protocol` 41 → 53).
  - **W28-2 (`46a1570`)**: Added secret-free `sessionDiagnostics.ts` snapshot & `DiagnosticsBar` copy-to-clipboard to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 132 `node:test` tests, 42 suites).
- **Wave 27 Highlights**:
  - **W27-1 (`9edeafe`)**: `cq-engine` arbiter, channelizer, watch, and TX invariant hardening (`DeviceArbiter` slice cap `128` & `DeviceRxOnly`, `MultiVfoChannelizer` fail-closed squelch & discontinuity reset, `TxPipeline::arm()` `AlreadyTransmitting` & `rx_only` rejection, bounded `MemoryEventLog` `1024` & `reconcile_active_lease()`; `cq-engine` 59 → 66).
  - **W27-2 (`20977e2`)**: Added waterfall colormaps (`turbo`/`viridis`/`classic`/`grayscale`) & dynamic-range presets with safe `localStorage` persistence to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 125 `node:test` tests, 39 suites).
- **Wave 26 Highlights**:
  - **W26-1 (`6d39861`)**: `cq-dsp` numerical stability & `f64` accumulator hardening across 10 files (FFT/DNR pre-scaling, `BiquadLpf` low-`sr` stability, `HalfBandStage::fallback_f64`, `f32::MAX` & subnormal stress verified in `zero_alloc.rs`; `cq-dsp` 40 → 44).
  - **W26-2 (`c5422f5`)**: Added bounded in-memory `SIMG` capture history & preview strip with max item/byte budgets to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 115 `node:test` tests, 36 suites).
- **Wave 25 Highlights**:
  - **W25-1 (`234d3f2`)**: Hardened 11 `cq-decoders` modules against real-world RF edge cases (fixed `adsb` `cpr_nl`/`cpr_mod` clamps & 4,096-ICAO cap, `ais` `decode_six_bit_string` loop bound, `aprs` `f64` running sums & AX.25 address termination, `ft8_common` `igrid4 < MAX_GRID4` & 16 MS resampler cap, `acars`/`cw` overflow-safe averages; `cq-decoders` 48 → 53).
  - **W25-2 (`cbbc3b0`)**: Added `DecoderPanel` search, decoder filter chips, clear action, count badge, and narrow-viewport responsive polish to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 100 `node:test` tests, 32 suites).
- **Wave 24 Highlights**:
  - **W24-1 (`cbab25e`)**: Hardened `cq-sentinel serve` with `ServeState.source: Box<dyn SdrBackend>`, fallible reads + structured `source.error` WS events, per-client `ClientThinStream` isolation, WS handshake/write and `rigctl` timeouts + `TCP_NODELAY`, and `rigctl` split/partial/burst hardening (`cq-sentinel` 77 → 83).
  - **W24-2 (`4af128b`)**: Added connection/latency health tiers, reconnect countdown, audio buffer/underrun status badge, and `SpectrumWaterfall` a11y (`aria-label`) + hover cursor readout to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 90 `node:test` tests, 29 suites).
- **Wave 23 Highlights**:
  - **W23-1 (`0a40364`)**: Hardened `crates/cq-hw/` with shared `connect_tcp_with_timeout`, `DROP_SHUTDOWN_TIMEOUT`, clean `Drop` teardown on `rtl_tcp`/`pluto_iiod`/`spyserver`, `rtlsdr_c` gain-table snapping & rate/freq guards, and callback-queue poison/timeout fixes in `hackrf_c`/`airspy_c`/`airspyhf_c`/`soapy_dlopen` (`cq-hw` 39 → 46).
  - **W23-2 (`5407b12`)**: Added ITU Region 1 (ES) quick-jump bookmarks (`localStorage`-persisted) and keyboard shortcuts (`ArrowLeft`/`ArrowRight` + `Shift` 10×, `M` mute, `Escape`) to CQ Studio, live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 75 `node:test` tests, 23 suites).
- **Wave 21–22 Highlights**:
  - **W21-1 (`f71de3b`)**: Clean `BrokenPipe` exit `0` handling (no exit `101` panic when piping `--json | head`), `--rate` alias across `spectrum`/`tune`/`scan`/`decode`/`record`/`watch`, `--device` wired on `record` and `watch`, and 11-test `cli_qa_matrix.rs`.
  - **W21-2 (`23f499e`) & W22-2 (`953c5cf`)**: CQ Studio live at `https://cq-studio.pabloescriva.com` (`HTTP/2 200`), endpoint presets, `bridge.ping` RTT/throughput badges, `SIMG` PNG & `DecoderPanel` JSONL/CSV export.
  - **Live OTA HIL QA**: Bazzite RTL-SDR Blog V4 live OTA verified for FM/Auto-ID/ADS-B in [`docs/qa/BAZZITE_HIL_QA_REPORT.md`](qa/BAZZITE_HIL_QA_REPORT.md). Meteor-M2 LRPT remains **Experimental** (synthetic RF tests only pending real pass captures under `B-03`).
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
- **Waves 12–15 Highlights**:
  - **W15-3 (`91695be`)**: Atomic TLE cache writes (`sgp4.rs`) and bandplan overflow/non-ASCII/NaN guards (`bandplan.rs`) in `crates/cq-engine/` (`cq-engine` 40 → 45).
  - **W15-1 (`f4b71bf`) & W14-1 (`f69af4d`)**: `apps/cq-studio` `npm test` suite (`15` Bridge WS protocol & vector parity tests + `16` pure signal/waterfall/SIMG/audio helper tests, zero new npm deps) and `decodeSimg` zero-pixel parity fix.
  - **W14-3 (`2dddb6e`) & W13-2 (`b80a561`) & W12-2 (`09051ad`)**: Atomic `0o600` `session.json` lifecycle with stale-PID/FIFO guards and `rigctl` edge hardening, multi-client `serve` E2E, Thin-Stream `SIMG` parity, live-client shutdown, and `doctor --fix` safety tests in `crates/cq-sentinel/` (`cq-sentinel` 39 → 53).
- **Prior Wave 11 Sentinel Wiring & Hardware Protocol Hardening**:
  - **W11-1 (`8842fc6`)**: Wired embedded ITU bandplan registry and `TxPipeline` CW loopback into `cq-sentinel` (39 `cq-sentinel` tests).
  - **W11-2 (`95eca05`)**: Hardened `rtl_tcp`, `spyserver`, `pluto_iiod`, and `sigmf` protocol/framing edge cases in `crates/cq-hw/` (31 `cq-hw` tests).
- **Prior Wave 10 Bandplan Registry, TX Loopback Wiring & Auto-ID Integration**:
  - **W10-1 (`48407a7` → `c34eff1`)**: Added embedded ITU bandplan registry (`bandplan.rs`, pure-Rust TOML subset parser, zero new deps) and wired `TxPipeline` loopback modulators to `cq_dsp::tx_mod` in `crates/cq-engine/` (40 `cq-engine` tests).
  - **W10-2 (`171775b` → `403afa7`)**: Wired deterministic `cq_dsp::auto_id` (`identify_with_spectrum`) into MCP `rf_identify_signal` / `rf_survey_band` and CLI `spectrum --json` / `scan --json` in `crates/cq-sentinel/` (36 `cq-sentinel` tests).
- **Wave 9 Auto-ID, TX Modulators & Exhaustive RPC Dispatch**:
  - **W9-1 (`8a21c41`)**: Added zero-alloc deterministic `auto_id` and clean-room `tx_mod` modulators in `crates/cq-dsp/`, covered by `zero_alloc.rs` (36 `cq-dsp` tests).
  - **W9-2 (`75e1e81`)**: Wired exhaustive compiler-enforced `41/41` `BridgeRpcCall` dispatch in `crates/cq-sentinel/src/serve.rs` with RX-only default and loopback-only `TxSafetyInterlock` (`check_tx_loopback_ready` enforcement; 32 `cq-sentinel` tests at merge).
- **Prior Wave 8 Oracle, Streaming & Sentinel Hardening**:
  - **W8-1 (`47348ef`)**: Expanded `cq-decoders` `rf_verification` to 22 tests with experimental oracle and edge-case coverage; fixed LoRa chunked streaming and Meteor-M2 LRPT non-finite IQ handling.
  - **W8-2 (`672a960`)**: Fixed `cq-sentinel` MCP JSON-RPC `-32600` (invalid request) and async job cancel-race bugs; added CLI error and Thin-Stream edge-case tests (30 `cq-sentinel` tests).
- **Prior Wave 7 Highlights**:
  - **W7-1 (`d217e3b`)**: Added `cq-engine` SigMF replay, watch preemption, and TX interlock edge-case tests (`crates/cq-engine/tests/sigmf_watch_tx_e2e.rs`, 34 `cq-engine` tests).
  - **W7-2 (`5651186`)**: Hardened `cq-dsp` and `cq-hw` edge cases and arbiter/framing invariants (27 `cq-dsp` tests, 27 `cq-hw` tests).
- **Experimental Decoders (`dmr`, `lora`, `vor`, `meteor-lrpt`)**: Wave 6 hardened edge-case handling — wrong-sync and corrupted-burst rejection, bounded finite 4FSK SNR estimation (`dmr`), corrupted header/CRC/preamble rejection (`lora`), invalid subcarrier deviation and short-input rejection (`vor`), plus noise/silence/non-finite input stability and fixed-seed repeatability tests. Wave 8 added LoRa chunked streaming and Meteor-M2 LRPT non-finite IQ handling fixes. All four remain **Experimental (synthetic RF only)** pending real RF captures under `B-03`.
- **Protocol & Thin-Stream Cleanup**: Wave 6 aligned `cq-protocol` RPC documentation (`41` typed methods) and `ThinStreamConfig::is_within_budget` upper-bound documentation (`<= 300 KB/s`), and wired unit-tested per-second wire budget accounting (`encode_frame_with_budget`) into `cq-sentinel serve`.

## Legacy Reference Suite (C++ Baseline)

During Phases 0–3, the existing C++ verification harness from V1 serves as the sensitivity floor:
- Source: `SDRStudio/tests/rf_verification/rf_decoder_verify.cpp` (8/8 passing baseline)
- Minimum parity requirement: **0.0 dB regression** when porting decoders to `crates/cq-decoders/`.

## Benchmark Matrix (`benchmarks/`)

| Subsystem / Protocol | Reference Standard | Acceptance Gate |
| :--- | :--- | :--- |
| **USB / Ring Buffer** | Physical RTL-SDR Blog V4 @ `2.048` / `2.4 MSPS` | 60 min continuous, **0 dropped blocks**, bounded RSS |
| **Hot-Path DSP** | Allocator counter test in CI | **0 heap allocations** per `IqBlock` inside hot loop |
| **FT8 / FT4** | `WSJT-X` (`jt9`) | Sensitivity parity at `-15 / -18 / -19.0 / -21 dB` (AWGN + Watterson fading) |
| **APRS (1200 AFSK)** | `Dire Wolf` on **WA8LMF TNC Test CD** | Equal or greater decoded frame count |
| **ADS-B (1090 MHz)** | `readsb` / `dump1090` | Valid CRC frames/min on identical IQ fixture |
| **CW Skimmer** | Synthetic QRM (+12 dB) + real EA beacons | Exact WPM/callsign recovery |
| **DMR** | Standard test burst | `0% BER` on clean vector (**Experimental** — synthetic RF only pending `B-03`) |
| **LoRa / VOR** | Clean synthetic vectors | Deterministic edge-case hardened (**Experimental** — synthetic RF only pending `B-03`) |
| **NOAA APT** | `SatDump` | Clean sync lock + calibrated PNG output |
| **Meteor-M2 LRPT** | `SatDump` | **≥95% CADU count** on ≥5 real M2-3 / M2-4 passes |

## Two-Tier CI Execution

- **Tier 1 (every PR, GitHub-hosted runners)**: Synthetic calibrated vectors and small SigMF clips (`<= 1 MB`) stored under versioned fixtures or fetched by pinned SHA-256. Runs `fmt`, `clippy -D warnings`, `cargo test`, zero-alloc test, DCO check, and `cargo-deny`.
- **Tier 2 (nightly & pre-release, self-hosted HIL runner)**: Dedicated Raspberry Pi / Bazzite host with physical RTL-SDR Blog V4. **Never triggered by untrusted external PRs.** Executes real soak tests, R828D HF upconverter sanity, gain curves, and writes JSON telemetry summaries.
