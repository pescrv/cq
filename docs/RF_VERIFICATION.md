# RF Verification & Golden Oracle

The goal: no unverified DSP. Decoder ports and DSP optimizations should be gated by reproducible benchmarks against reference tools. That gate is not running yet.

## Current Verification Status (`89fced2`)

Decoder test vectors in `cq-decoders` (`rf_verification`, the "golden oracle") come from our own encoders. They are **self-consistency tests**: they cannot catch a misunderstanding shared by encoder and decoder.

### Independent results ([audit](qa/WAVE_1_31_AUDIT.md), 2026-12-26)

| Decoder | Independent generator | Result |
| :--- | :--- | :--- |
| APRS (audio input) | Dire Wolf `gen_packets` | 4/4 clean; **55/100** on the `-n 100` rising-noise file |
| FT8 | WSJT-X `ft8sim` | 10/10 at 0, -10 and **-15 dB**; **2/10 at -18 dB**; 0/10 at -20 dB. `CQ PJ4/K1ABC` and free text not decoded |

### Status

| Item | State | Evidence |
| :--- | :--- | :--- |
| ADS-B | **Works** | Real 1090 MHz capture ([HIL report](qa/BAZZITE_HIL_QA_REPORT.md)) |
| APRS, FT8 | **Partial** | Table above; below the gates in the benchmark matrix (FT8 measured about -15 dB) |
| Other decoders | **Partial** | Self-consistency and edge-case tests only; DMR, LoRa, VOR, Meteor-M2 LRPT have no real captures |
| `decode` on I/Q | **Not yet** (except ADS-B) | Only the I component is passed on. APRS packets that decode as audio give 0 when FM-modulated to IQ (A5) |
| Hot-path zero allocation | **Works** | `cq-dsp` `zero_alloc` test, run locally |
| Comparisons vs `jt9`, `direwolf`, `readsb`, `satdump` | **Not yet** | Scripts in `benchmarks/`; no published measurements |
| 60-minute soak | **Not yet** | Never run |
| CI | **Not yet** | GitHub Actions disabled (billing); checks run locally |

## Legacy Reference Suite (C++ Baseline)

During Phases 0–3, the existing C++ verification harness from V1 serves as the sensitivity floor:
- Source: `SDRStudio/tests/rf_verification/rf_decoder_verify.cpp` (8/8 passing baseline)
- Minimum parity requirement: **0.0 dB regression** when porting decoders to `crates/cq-decoders/`.

## Benchmark Matrix (`benchmarks/`)

These are targets, not results.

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

## Two-Tier CI Execution (planned design; not running today)

- **Tier 1 (every PR, GitHub-hosted runners)**: Synthetic calibrated vectors and small SigMF clips (`<= 1 MB`) stored under versioned fixtures or fetched by pinned SHA-256. Runs `fmt`, `clippy -D warnings`, `cargo test`, zero-alloc test, DCO check, and `cargo-deny`.
- **Tier 2 (nightly & pre-release, self-hosted HIL runner)**: Dedicated Raspberry Pi / Bazzite host with physical RTL-SDR Blog V4. **Never triggered by untrusted external PRs.** Executes real soak tests, R828D HF upconverter sanity, gain curves, and writes JSON telemetry summaries.
