# CQ

**Single-binary Rust SDR engine (`CQ Sentinel`) and cross-platform workstation (`CQ Studio`).**

CQ replaces fragile chains of `rtl_sdr` + `ffmpeg` + `satdump` + Python glue + headless OpenGL plugins with one native binary (`cq-sentinel`, target ~15 MB) built for real radio hardware, deterministic CLI pipelines, autonomous monitoring, safe RX-only MCP automation, and **CQ Studio** (Tauri v2 desktop UI).

> Status: **Private (`pescrv/cq`), Waves 12–30 complete (`353` Rust workspace tests + `153` CQ Studio tests = `506` passing, `0` failed; local CI on `oracle-server` / `B-06`).** This repository is not yet publicly released. Hardware claims below distinguish explicitly between tested hardware, experimental support, and planned work.

## Family Overview

| Component | Name | Role | License |
| :--- | :--- | :--- | :--- |
| CLI / Daemon / MCP | **CQ Sentinel** (`cq-sentinel`) | Zero-dependency native binary for `doctor`, `spectrum`, `tune`, `scan`, `decode`, `sat`, `record`, `watch`, `mcp`, `serve` | `AGPL-3.0-or-later` |
| Desktop UI | **CQ Studio** | Tauri v2 + React 19 workstation backed directly by `cq-sentinel serve` ([`apps/cq-studio/`](apps/cq-studio/README.md), live web preview at [`https://cq-studio.pabloescriva.com/`](https://cq-studio.pabloescriva.com/) `HTTP/2 200`, clean `tsc --noEmit`, Vite build & `153/153` `npm test` tests across 48 suites; native Tauri bundling pending) | `AGPL-3.0-or-later` |
| Wire & Schema Spec | `cq-protocol` | Binary frames (`SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG`), Bridge RPC, Thin-Stream, and MCP JSON schemas | `MIT OR Apache-2.0` |

## Intended CLI Surface

```bash
cq-sentinel doctor --json                   # USB, Blog V4, udev, kernel DVB driver & ring-buffer self-test
cq-sentinel spectrum 144M..146M --peaks     # Sweep with noise floor & ITU bandplan annotation
cq-sentinel tune 145.775M --mode nfm        # Demodulate to audio / WAV / OGG-Opus (no ffmpeg)
cq-sentinel scan --band 2m-repeaters        # Parallel multi-VFO capture inside one passband (no retuning)
cq-sentinel decode adsb --json              # Streaming & UTC-windowed digital decoders
cq-sentinel sat predict --hours 24          # SGP4 pass prediction + Doppler tracking
cq-sentinel record 144.8M --sigmf           # SigMF v1.0.0 recording + pre-trigger replay
cq-sentinel watch --config sentinel.toml    # Autonomous 24/7 watch with satellite preemption
cq-sentinel mcp                             # Native RX-only MCP server (stdio/HTTP, no Node.js)
cq-sentinel serve --port 5259               # Drop-in backend for CQ Studio + Thin-Stream remote node
```

*Note: `cq-sentinel doctor`, `bench`, and core CLI/MCP/daemon wiring are active on `origin/main` (`8011d33`, **`353` Rust workspace tests + `153` Studio tests = `506` passing, `0` failed** via local CI on `oracle-server` — `B-06`: GitHub Actions CI is disabled due to a private-repo billing limit). Rust breakdown: `cq-decoders` 53 [31 unit + 22 `rf_verification`], `cq-dsp` 44 [42 unit + 2 `zero_alloc`], `cq-engine` 66 [47 unit + 4 `multi_sdr_engine` + 15 `sigmf_watch_tx_e2e`], `cq-hw` 46, `cq-protocol` 53, `cq-sentinel` 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]. Recent waves include **W30-1 (`8011d33`)**: real `SmtrFrame.clip_ratio`, real `SconFrame.snr_db`, `fft_window` respected, `ServeState::set_source()` lease handoff, and live Bazzite OTA WS E2E proof (`RTL-SDR Blog V4` → `rtl_tcp` → `cq-sentinel serve` → all 5 canonical binary frames; `cq-sentinel` 88 → 91); **W30-2 (`85f7685`)**: waterfall Freeze/Resume, Clear, and rolling FPS readout live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 153 `node:test` tests, 48 suites); **W29-1 (`935caea`)**: `cq-sentinel serve --device <URI> --freq <HZ> --rate <HZ>` unlocks live real-RF streaming (`rtl_tcp://`, `pluto://`, `spyserver://`, `sigmf://`) directly to CQ Studio Web/Desktop (`cq-sentinel` 83 → 88); **W29-2 (`423e8ef`)**: `SMeter` peak-hold/decay profiles (`Fast`/`Medium`/`Slow` + `Reset`) and VFO tuning step presets (`1 kHz`–`1 MHz`) live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 143 `node:test` tests, 46 suites); **W28-1 (`175ff01`)**: completed the full 6-crate Rust hardening sweep in `cq-protocol` (`checked_add`/`checked_mul`, `decode_strict`/`validate`, `rigctl` float-to-`u64` & arg-count guards, MCP compact JSON budget fallback, RPC overflow/non-finite bounds, `MIT OR Apache-2.0` clean; `cq-protocol` 41 → 53); **W28-2 (`46a1570`)**: secret-free `sessionDiagnostics.ts` snapshot & `DiagnosticsBar` copy-to-clipboard live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 132 `node:test` tests, 42 suites); **W27-1 (`9edeafe`)**: `cq-engine` arbiter, channelizer, watch, and TX invariant hardening (`DeviceArbiter` slice cap `128` & `DeviceRxOnly`, `MultiVfoChannelizer` fail-closed squelch & discontinuity reset, `TxPipeline::arm()` `AlreadyTransmitting` & `rx_only` rejection, bounded `MemoryEventLog` `1024` & `reconcile_active_lease()`; `cq-engine` 59 → 66); **W27-2 (`20977e2`)**: waterfall colormaps (`turbo`/`viridis`/`classic`/`grayscale`) & dynamic-range presets with safe `localStorage` persistence live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 125 `node:test` tests, 39 suites); **W26-1 (`6d39861`)**: `cq-dsp` numerical stability & `f64` accumulator hardening across 10 files (FFT/DNR pre-scaling, `BiquadLpf` low-`sr` stability, `HalfBandStage::fallback_f64`, `f32::MAX` & subnormal stress verified in `zero_alloc.rs`; `cq-dsp` 40 → 44); **W26-2 (`c5422f5`)**: bounded in-memory `SIMG` capture history & preview strip with max item/byte budgets live at `https://cq-studio.pabloescriva.com/` (`apps/cq-studio` → 115 `node:test` tests, 36 suites); **W25-1 (`234d3f2`)**: 11-module `cq-decoders` real-world RF edge-case hardening (fixed `adsb` `cpr_nl`/`cpr_mod` clamps & 4,096-ICAO cap, `ais` `decode_six_bit_string` loop bound, `aprs` `f64` running sums & AX.25 address termination, `ft8_common` `igrid4 < MAX_GRID4` & 16 MS resampler cap, `acars`/`cw` overflow-safe averages; `cq-decoders` 48 → 53); **W25-2 (`cbbc3b0`)**: `DecoderPanel` search, decoder filter chips, clear action, count badge, and narrow-viewport responsive polish; **W24-1 (`cbab25e`)**: `ServeState.source: Box<dyn SdrBackend>`, fallible reads + structured `source.error` WS events, per-client `ClientThinStream` isolation, WS handshake/write & `rigctl` timeouts + `TCP_NODELAY`, and `rigctl` split/partial/burst hardening (`cq-sentinel` 77 → 83); **W24-2 (`4af128b`)**: connection/latency health tiers, reconnect countdown, audio buffer/underrun status badge, and `SpectrumWaterfall` a11y (`aria-label`) + hover cursor readout; **W23-1 (`0a40364`)**: shared `connect_tcp_with_timeout`, `DROP_SHUTDOWN_TIMEOUT`, clean `Drop` teardown on `rtl_tcp`/`pluto_iiod`/`spyserver`, `rtlsdr_c` gain-table snapping & rate/freq guards, and callback-queue poison/timeout fixes in `hackrf_c`/`airspy_c`/`airspyhf_c`/`soapy_dlopen` (`cq-hw` 39 → 46); **W23-2 (`5407b12`)**: ITU Region 1 (ES) quick-jump bookmarks (`localStorage`-persisted) and keyboard shortcuts (`ArrowLeft`/`ArrowRight` + `Shift` 10×, `M` mute, `Escape`); **W21-1 (`f71de3b`)**: clean `BrokenPipe` exit `0` handling (no exit `101` panic when piping `--json | head`), `--rate` alias across `spectrum`/`tune`/`scan`/`decode`/`record`/`watch`, `--device` wired on `record` and `watch`, and 11-test `cli_qa_matrix.rs`; **W22-2 (`953c5cf`) & W21-2 (`23f499e`)**: endpoint presets, `bridge.ping` RTT/throughput badges, `SIMG` PNG & `DecoderPanel` JSONL/CSV export; plus Waves 12–19 hardening and `Bazzite` RTL-SDR Blog V4 live OTA verification for FM/Auto-ID/ADS-B in [`docs/qa/BAZZITE_HIL_QA_REPORT.md`](docs/qa/BAZZITE_HIL_QA_REPORT.md). Experimental clean-room decoders (`dmr`, `lora`, `vor`, `meteor-lrpt`) remain verified on synthetic RF tests only; remaining hardware-in-the-loop gates await physical RF captures (`B-03`). See [`ROADMAP.md`](ROADMAP.md).*

## Architecture

```text
  CLI / TUI       MCP (RX-only)      watch (SGP4)        CQ Studio (Tauri v2)
      \                |                  |                       /
       +---------------+------------------+----------------------+
                       |  in-process or WebSocket (Thin-Stream 80-300 KB/s)
                 [cq-protocol]  (MIT OR Apache-2.0)
                       |
                 [cq-engine]    DeviceArbiter (P0..P4 leases + VfoSlice + multi-dongle)
                /      |      \
         [cq-dsp]   [cq-hw]   [cq-decoders]
```

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the full design, [`docs/OSS_STRATEGY.md`](docs/OSS_STRATEGY.md) for licensing, brand, governance, DevOps, and sustainability decisions, and [`docs/guides/remote-pi-thin-stream.md`](docs/guides/remote-pi-thin-stream.md) for running headless remote Raspberry Pi nodes over Thin-Stream.

## Honest Hardware Support Matrix

| Device | Current Status in V2 | Target Tier |
| :--- | :--- | :--- |
| Synthetic `SimDevice` | Implemented & tested in CI | Built-in |
| RTL-SDR Blog V4 (R828D) | Live OTA verified on Bazzite for FM/Auto-ID/ADS-B ([`docs/qa/BAZZITE_HIL_QA_REPORT.md`](docs/qa/BAZZITE_HIL_QA_REPORT.md)); `hw-rtlsdr-c` active | Tier 1 (static `rtl-sdr-blog` + `libusb`) |
| `rtl_tcp` / `SigMF` files | Phase 1 in progress | Built-in |
| ADALM-Pluto (PlutoSDR) | Planned (pure Rust TCP `iiod` + AD9361 FIR) | Tier 1 |
| Airspy R2 / Mini / HF+ | Planned (static C driver) | Tier 1 |
| HackRF One | Planned (static `libhackrf`) | Tier 1 |
| LimeSDR / BladeRF / USRP / SDRplay | Untested (testers welcome via `dlopen` `libSoapySDR`) | Tier 2 |

## Building (Phase 0 Bootstrap)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p cq-sentinel -- doctor --json
```

## Upstream Acknowledgements

CQ stands on the shoulders of open-source radio pioneers: **Alexandre Rouma (`SDR++`)**, **Aang23 & contributors (`SatDump`)**, **Joe Taylor K1JT & team (`WSJT-X`)**, **John Langner WB2OSZ (`Dire Wolf`)**, **Osmocom (`rtl-sdr`)**, and **RTL-SDR Blog (`rtl-sdr-blog`)**.

## License & Trademarks

- Core engine, DSP, hardware layer, decoders, CLI, and CQ Studio: **`AGPL-3.0-or-later`** ([`LICENSE`](LICENSE)).
- `cq-protocol`: **`MIT OR Apache-2.0`** ([`crates/cq-protocol/LICENSE-MIT`](crates/cq-protocol/LICENSE-MIT), [`crates/cq-protocol/LICENSE-APACHE`](crates/cq-protocol/LICENSE-APACHE)).
- Names, icons, logos, and official `cqradio.dev` release channels are protected by [`TRADEMARK.md`](TRADEMARK.md).

73 de **EA4JGC** (`pescrv`).
