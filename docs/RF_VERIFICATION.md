# RF Verification & Golden Oracle

CQ refuses to ship unverified DSP. Every decoder port and DSP optimization is gated by deterministic, reproducible benchmarks against industry reference tools.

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
| **DMR** | Standard test burst | `0% BER` on clean vector |
| **NOAA APT** | `SatDump` | Clean sync lock + calibrated PNG output |
| **Meteor-M2 LRPT** | `SatDump` | **≥95% CADU count** on ≥5 real M2-3 / M2-4 passes |

## Two-Tier CI Execution

- **Tier 1 (every PR, GitHub-hosted runners)**: Synthetic calibrated vectors and small SigMF clips (`<= 1 MB`) stored under versioned fixtures or fetched by pinned SHA-256. Runs `fmt`, `clippy -D warnings`, `cargo test`, zero-alloc test, DCO check, and `cargo-deny`.
- **Tier 2 (nightly & pre-release, self-hosted HIL runner)**: Dedicated Raspberry Pi / Bazzite host with physical RTL-SDR Blog V4. **Never triggered by untrusted external PRs.** Executes real soak tests, R828D HF upconverter sanity, gain curves, and writes JSON telemetry summaries.
