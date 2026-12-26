# CQ

**Single-binary Rust SDR engine (`CQ Sentinel`) and cross-platform workstation (`CQ Studio`).**

CQ replaces fragile chains of `rtl_sdr` + `ffmpeg` + `satdump` + Python glue + headless OpenGL plugins with one native binary (`cq-sentinel`, target ~15 MB) built for real radio hardware, deterministic CLI pipelines, autonomous monitoring, safe RX-only MCP automation, and **CQ Studio** (Tauri v2 desktop UI).

> Status: **Private (`pescrv/cq`), Waves 12–19 complete (`279` Rust workspace tests passing in local CI / `B-06`; `34/34` CQ Studio tests & frontend build verified).** This repository is not yet publicly released. Hardware claims below distinguish explicitly between tested hardware, experimental support, and planned work.

## Family Overview

| Component | Name | Role | License |
| :--- | :--- | :--- | :--- |
| CLI / Daemon / MCP | **CQ Sentinel** (`cq-sentinel`) | Zero-dependency native binary for `doctor`, `spectrum`, `tune`, `scan`, `decode`, `sat`, `record`, `watch`, `mcp`, `serve` | `AGPL-3.0-or-later` |
| Desktop UI | **CQ Studio** | Tauri v2 + React 19 workstation backed directly by `cq-sentinel serve` ([`apps/cq-studio/`](apps/cq-studio/README.md) scaffold + live UI components, clean `tsc --noEmit`, Vite build & `34/34` `npm test` tests; native Tauri bundling pending) | `AGPL-3.0-or-later` |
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

*Note: `cq-sentinel doctor`, `bench`, and core CLI/MCP/daemon wiring are active on `origin/main` (`279` passing Rust workspace tests via local CI `B-06`, Waves 12–19 `cb8375a`: `cq-decoders` 48 [26 unit + 22 `rf_verification`], `cq-dsp` 40 [38 unit + 2 `zero_alloc`: `hot_path_dsp_performs_zero_heap_allocations` + `hot_path_dsp_non_finite_and_single_sample_zero_alloc`], `cq-engine` 50 [32 unit + 4 `multi_sdr_engine` + 14 `sigmf_watch_tx_e2e`], `cq-hw` 34, `cq-protocol` 41, `cq-sentinel` 66 [42 unit + 5 `bridge_vectors` + 2 `doctor_cli` + 17 `integration`], plus `34/34` `apps/cq-studio` `npm test` tests [`7` suites: `18` Bridge WS + `16` pure signal/waterfall/SIMG/audio helpers, clean `tsc --noEmit` & Vite build, zero new npm deps] — including Wave 19 W19-1 [`bf42c29` → `cb8375a`] Wave 2 decoders (`dmr`, `lora`, `meteor_lrpt`, `vor`) non-finite, zero/sub-Nyquist sample-rate loop/blowup, and integer-overflow hardening in `crates/cq-decoders/` [45 → 48; all 22 `rf_verification` golden oracle tests preserved], Wave 19 W19-2 [`d57056c` → `ca918b6`] `serve.rs`, `doctor.rs`, and `input.rs` hardening (RPC bounds, 256 KiB WS text limit, Thin-Stream empty-raw fix, client drop guards, IPv6 bracketing/zone IDs, dry-run `doctor --fix` messaging, WAV OOM caps, strict URI/port validation) in `crates/cq-sentinel/` [59 → 66], Wave 18 W18-1 [`d03de98` → `59a8eac`] bounded WS handshake & strict RFC 6455 frame validation (`ws.rs`), bounded MCP line reader with exact drain + `-32600`/`-32700` recovery & freq/span/angle bounds (`mcp.rs`), and CLI zero-rate/invalid-range/sat-param validation (`cli_ops.rs`) in `crates/cq-sentinel/` [53 → 59], Wave 18 W18-2 [`69b3086` → `c251784`] non-finite/zero-rate `SFFT`/`SAUD` guards, stale WS callback & double-disconnect protection, `send()` failure cleanup, truncated `tileToRgba` rejection, and `DecoderPanel`/`SMeter`/`SpectrumWaterfall` & audio parameter sanitization in `apps/cq-studio/` [31 → 34], Wave 17 W17-2 [`65f33e5` → `37e9114`] Wave 1 decoders non-finite, zero/short-boundary, and malformed-input hardening across `acars`, `adsb`, `ais`, `aprs`, `cw`, `ft4`, `ft8`, `ft8_common`, `noaa_apt`, and `pocsag` in `cq-decoders` [43 → 45; all 22 `rf_verification` golden oracle tests preserved], Wave 17 W17-1 [`4d0b41b` → `4444209`] `DeviceArbiter::acquire_lease` zero sample-rate rejection (`ArbiterError::InvalidSampleRate`), saturating `alloc_id`, and `within_usable_passband` zero-rate guard in `cq-engine`, Wave 16b W16-3 [`6d3ac9c` → `c38ac43`] TX interlock and `SimDevice` non-finite/boundary edge-case hardening in `cq-hw`, Wave 16b W16-2 [`a805876` → `b014a05`] non-finite, zero-sample-rate, overflow, and 1-sample boundary hardening preserving zero-alloc in `cq-dsp`, Wave 16a W16-1 [`29f5a79`] `ThinStreamBudget` overflow fix, `SaudFrame::encode` `checked_mul`, and boundary/wraparound/RPC serde edge tests in `cq-protocol`, Wave 15 W15-3 [`91695be`] atomic TLE cache writes and bandplan overflow/non-ASCII/NaN guards in `cq-engine`, Wave 15 W15-1 [`f4b71bf`] extracted pure signal/waterfall/SIMG/audio helpers with `16` unit tests in `apps/cq-studio` [zero new npm deps], Wave 14 W14-3 [`2dddb6e`] atomic `0o600` `session.json` + stale-PID/FIFO & `rigctl` edge hardening in `cq-sentinel`, Wave 14 W14-1 [`f69af4d`] `apps/cq-studio` Bridge WS binary frame parser & vector parity tests [zero new npm deps] and `decodeSimg` zero-pixel parity fix, Wave 13 W13-2 [`b80a561`] multi-client `serve` E2E, Thin-Stream `SIMG` parity & live-client shutdown tests, Wave 13 W13-1 [`8cd8ec0`] `apps/cq-studio` npm lockfile + clean `tsc --noEmit` & Vite build verification, Wave 13 W13-3 [`001e849`] [remote Raspberry Pi & Thin-Stream guide](docs/guides/remote-pi-thin-stream.md), Wave 12 W12-1 [`f414885`] & W12-4 [`dfff63e`] CQ Studio Tauri v2 + React 19 UI scaffold and live spectrum/waterfall/S-meter/decoder/SIMG/VFO/audio components, Wave 12 W12-2 [`09051ad`] graceful `serve` shutdown handle and `doctor --fix` safety tests, Wave 11 W11-1 [`8842fc6`] ITU bandplan registry and `TxPipeline` CW loopback wired into `cq-sentinel`, Wave 11 W11-2 [`95eca05`] `rtl_tcp`, `spyserver`, `pluto_iiod`, and `sigmf` protocol/framing edge-case hardening in `cq-hw`, Wave 10 W10-1 [`48407a7` → `c34eff1`] embedded ITU bandplan registry and `TxPipeline` loopback modulators wired to `cq_dsp::tx_mod`, Wave 10 W10-2 [`171775b` → `403afa7`] deterministic `cq_dsp::auto_id` (`identify_with_spectrum`) wired into MCP `rf_identify_signal` / `rf_survey_band` and CLI `spectrum --json` / `scan --json`, Wave 9 W9-1 [`8a21c41`] zero-alloc deterministic `auto_id` and clean-room `tx_mod` modulators covered by `zero_alloc.rs`, Wave 9 W9-2 [`75e1e81`] exhaustive compiler-enforced `41/41` `BridgeRpcCall` dispatch with RX-only & loopback-only `TxSafetyInterlock`, Wave 8 W8-1 [`47348ef`] experimental oracle tests plus LoRa chunked streaming & Meteor LRPT non-finite IQ fixes, Wave 8 W8-2 [`672a960`] MCP JSON-RPC `-32600` & async cancel-race fixes plus CLI/Thin-Stream edge tests, Wave 7 `cq-engine` SigMF replay/watch preemption/TX interlock edge-case tests [`d217e3b`] and `cq-dsp`/`cq-hw` hardening [`5651186`], and experimental clean-room decoders `dmr`, `lora`, `vor`, `meteor-lrpt` verified on synthetic RF tests only). Remaining hardware-in-the-loop gates await physical RF captures (`B-03`); see [`ROADMAP.md`](ROADMAP.md).*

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
| RTL-SDR Blog V4 (R828D) | Scaffolding ready (`hw-rtlsdr-c`) | Tier 1 (static `rtl-sdr-blog` + `libusb`) |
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
