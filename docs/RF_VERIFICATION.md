# RF Verification & Golden Oracle

The goal: no unverified DSP. Decoder ports and DSP optimizations should be gated by reproducible benchmarks against reference tools. That gate is not running yet.

## Current Verification Status (after Wave 35)

Decoder test vectors in `cq-decoders` (`rf_verification`, the "golden oracle") come from our own encoders. They are **self-consistency tests**: they cannot catch a misunderstanding shared by encoder and decoder.

### Independent results

| Decoder | Independent generator | Result |
| :--- | :--- | :--- |
| APRS (audio input) | Dire Wolf `gen_packets` | 4/4 clean; **65/100** on the `-n 100` rising-noise file (Dire Wolf: 72) |
| FT8 | WSJT-X `ft8sim` | Table below |

### FT8 sensitivity (WSJT-X `ft8sim`, `CQ K1ABC FN42`, 1500 Hz, AWGN, 50 files per level)

| `ft8sim` SNR (2500 Hz) | Before W35-1 | Now | Reported SNR (mean ± sd) | False messages |
| :--- | :--- | :--- | :--- | :--- |
| -15 dB | 10/10 (audit) | **50/50** | -15.1 ± 0.3 dB | 0 |
| -18 dB | 22/50 | **50/50** | -18.2 ± 0.4 dB | 0 |
| -20 dB | 0/50 | **46/50** | -20.4 ± 0.5 dB | 0 |
| -21 dB | not measured | 30/50 | -21.2 ± 0.5 dB | 0 |

Reported SNR is within about 0.4 dB of the generated value (mean). Reproduce with `cargo run --release -p cq-decoders --example ft8_eval`. These are single signals in white noise: no fading, crowded band or off-air comparison with `jt9` yet. `CQ PJ4/K1ABC` and free text are still not decoded (0/10 each at 0 dB).

### Noise rejection

- **NOAA APT** (W35-1): 10 minutes of white noise gives **0 events** (before: 246 lines marked synced). No real pass or `SatDump` comparison yet.
- **POCSAG** (W33-1): a batch is accepted only when half of its codewords are clean. Before, white noise produced a false page about every 23 s; 10 minutes now gives none.

### Status

| Item | State | Evidence |
| :--- | :--- | :--- |
| ADS-B | **Works** | Real 1090 MHz capture ([HIL report](qa/BAZZITE_HIL_QA_REPORT.md)) |
| FT8 | **Works on generated signals** | Tables above; fading and `jt9` parity not measured |
| APRS | **Partial** | Below Dire Wolf on the noisy file; WA8LMF Test CD not run |
| Other decoders | **Partial** | Self-consistency and edge-case tests, plus the noise checks above; DMR, LoRa, VOR, APT have no real captures |
| Meteor-M2 LRPT | **Not yet** | Demodulator broken: no frame recovered even from a clean synthetic signal |
| `decode` on I/Q | **Works on generated signals** | Off-centre I/Q through one front end |
| Physical RTL-SDR with native `rtlsdr://` | **Not yet** | No physical test |
| Hot-path zero allocation | **Works** | `cq-dsp` `zero_alloc` test, run locally |
| Comparisons vs `jt9`, `direwolf`, `readsb`, `satdump` | **Not yet** | Scripts in `benchmarks/`; no published measurements beyond those above |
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
