# RF Verification & Golden Oracle

CQ refuses to ship unverified DSP. Every decoder port and DSP optimization is gated by deterministic, reproducible benchmarks against industry reference tools.

## Current Verification Status (Wave 11)

- **Local CI (`B-06`)**: **`215` workspace tests passing, `0` failed** (`8842fc6` / `c1c9c33`: `cq-decoders` 43 [21 unit + 22 `rf_verification`], `cq-dsp` 36 [35 unit + 1 `zero_alloc`], `cq-engine` 40 [22 unit + 4 `multi_sdr_engine` + 14 `sigmf_watch_tx_e2e`], `cq-hw` 31, `cq-protocol` 26, `cq-sentinel` 39 [19 unit + 5 `bridge_vectors` + 1 `doctor_cli` + 14 `integration`]; including `hot_path_dsp_performs_zero_heap_allocations` and all 22 `rf_verification` tests) via `SimDevice` and synthetic RF vectors only. No physical SDR / HIL soak claims are made yet (`B-03`).
- **Wave 11 Sentinel Wiring & Hardware Protocol Hardening**:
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
