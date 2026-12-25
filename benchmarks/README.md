# CQ Golden RF Test Harness (`benchmarks/`)

Reproducible benchmark and regression verification harness aligned with
[`docs/RF_VERIFICATION.md`](../docs/RF_VERIFICATION.md).

## Legacy C++ Reference Baseline

During Phases 0–3, the V1 C++ verification suite provides the sensitivity floor:
- Source: `SDRStudio/tests/rf_verification/rf_decoder_verify.cpp` (11 suites: ADS-B 1090ES, APRS 1200 AFSK, AIS GMSK, FT8 LDPC + co-channel collision, ACARS AM-MSK, DMR 4-FSK C4FM, CW Skimmer 3-station, OTA stress [Watterson Rayleigh fading + adjacent QRM/QRN], NOAA APT, LoRa CSS preamble, APRS iGate formatting).
- Parity requirement when porting decoders to `crates/cq-decoders/`: **0.0 dB regression** against the golden oracle.

## Two-Tier Verification Matrix

| Tier | Runner | Workload | Acceptance Gate |
| :--- | :--- | :--- | :--- |
| **Tier 1** | Every PR (GitHub-hosted) | `cq-dsp` fmt, clippy `-D warnings`, unit tests, zero-alloc CI gate, synthetic calibrated vectors (`<= 1 MB`) | **0 heap allocations** in hot path; all unit & regression tests pass; DCO sign-off |
| **Tier 2** | Nightly / pre-release (self-hosted HIL) | Physical RTL-SDR Blog V4 @ `2.048` / `2.4 MSPS`, R828D HF upconverter sanity, gain curves | 60 min continuous soak, **0 dropped blocks**, bounded RSS |

### Reference Standards (Future `cq-decoders` Ports)

- **FT8 / FT4**: `WSJT-X` (`jt9`) at `-15 / -18 / -19.0 / -21 dB` (AWGN + Watterson 2-path fading, 1.0 Hz Doppler spread, 2 ms delay).
- **APRS (1200 AFSK)**: `Dire Wolf` on **WA8LMF TNC Test CD** (`>=` decoded frame count).
- **ADS-B (1090 MHz)**: `readsb` / `dump1090` (valid CRC-24 frames/min on identical `cf32_le` fixture).
- **CW Skimmer**: Synthetic +12 dB adjacent QRM (250 Hz offset) + impulsive QRN + real EA beacons.
- **DMR**: Standard 4-FSK RRC C4FM voice LC burst (`0% BER` on clean vector).
- **NOAA APT**: `SatDump` (sync lock + calibrated PNG output).
- **Meteor-M2 LRPT**: `SatDump` (`>= 95%` CADU count across `>= 5` real M2-3 / M2-4 passes).

## Running the Harness

```bash
# Tier 1 (CI-safe, no hardware required)
./benchmarks/run_benchmarks.sh --tier 1

# Tier 2 (self-hosted HIL runner with RTL-SDR Blog V4)
./benchmarks/run_benchmarks.sh --tier 2
```

## Fixture Integrity

External SigMF fixtures are pinned by SHA-256 in [`golden_manifest.json`](./golden_manifest.json).
Never commit large raw IQ files (`> 1 MB`) to git history; fetch them into `benchmarks/fixtures/`
(gitignored or cached by CI) and verify checksums before execution.
