# CQ Golden RF Test Harness (`benchmarks/`)

Reproducible benchmark and regression verification harness aligned with
[`docs/RF_VERIFICATION.md`](../docs/RF_VERIFICATION.md) and
[`docs/OSS_STRATEGY.md`](../docs/OSS_STRATEGY.md) §9.

Exact CLI protocols for comparing against `WSJT-X` (`jt9`), `Dire Wolf`, `readsb`/`dump1090`,
and `SatDump` live in [`COMPARE_REFERENCES.md`](./COMPARE_REFERENCES.md).

## Current Verification Status (No Fabricated Numbers)

### Verified Today (Tier 1, Synthetic / No Hardware Required)

- **Zero-alloc DSP hot path:** `crates/cq-dsp/tests/zero_alloc.rs::hot_path_dsp_performs_zero_heap_allocations` asserts **0 heap allocations** over 200 full iterations (`iq_pool` + NCO + FFT waterfall + half-band cascade + NFM/WFM/AM/SSB/CW + Farrow resampler w/ drift loop + Wiener DNR).
- **Synthetic golden oracle decoders (9/9):** [`crates/cq-decoders/tests/rf_verification.rs`](../crates/cq-decoders/tests/rf_verification.rs) covers:
  1. `adsb_1090es_golden_oracle_with_cfo_and_short_frames`
  2. `aprs_1200_afsk_golden_oracle`
  3. `ais_gmsk_9600_golden_oracle_types_1_and_5`
  4. `acars_am_msk_golden_oracle`
  5. `cw_skimmer_multichannel_and_qrm_stress`
  6. `pocsag_bch31_21_and_512_1200_2400_golden_oracle`
  7. `ft8_ldpc_awgn_collision_and_watterson_fading` (hard assertion at `-10.0 dB` synthetic AWGN; co-channel collision; Watterson fading @ `-8 dB`)
  8. `ft4_ldpc_costas_golden_oracle` (hard assertion at `-10.0 dB` synthetic AWGN)
  9. `noaa_apt_sync_a_and_b_scanline_assembly`

### Pending Physical Captures & External Reference Runs (`B-03`)

- Live RTL-SDR Blog V4 60-minute USB soak @ `2.048` / `2.4 MSPS` (**0 dropped blocks**, bounded RSS).
- Side-by-side reference runs on downloaded external captures pinned in [`golden_manifest.json`](./golden_manifest.json):
  - **FT8 / FT4:** `WSJT-X` (`jt9`) at `-15 / -18 / -19.0 / -21 dB` (AWGN + Watterson fading).
  - **APRS (1200 AFSK):** `Dire Wolf` on **WA8LMF TNC Test CD**.
  - **ADS-B (1090 MHz):** `readsb` / `dump1090` (valid CRC-24 frames/min on identical `cf32_le`/`cu8` fixture).
  - **NOAA APT & Meteor-M2 LRPT:** `SatDump` (`>= 95%` CADU count across `>= 5` real M2-3 / M2-4 passes).

## Legacy C++ Reference Baseline

The V1 C++ verification suite remains documented as the sensitivity floor reference:
- Source: `SDRStudio/tests/rf_verification/rf_decoder_verify.cpp` (11 suites: ADS-B 1090ES, APRS 1200 AFSK, AIS GMSK, FT8 LDPC + co-channel collision, ACARS AM-MSK, DMR 4-FSK C4FM, CW Skimmer 3-station, OTA stress [Watterson Rayleigh fading + adjacent QRM/QRN], NOAA APT, LoRa CSS preamble, APRS iGate formatting).
- Parity requirement when porting decoders to `crates/cq-decoders/`: **0.0 dB regression** against the golden oracle.

## Two-Tier Verification Matrix

| Tier | Runner | Workload | Acceptance Gate |
| :--- | :--- | :--- | :--- |
| **Tier 1** | Every PR / local CI | `cq-dsp` fmt, clippy `-D warnings`, unit tests, zero-alloc CI gate, synthetic golden oracle (`crates/cq-decoders/tests/rf_verification.rs`) | **0 heap allocations** in hot path; all unit & regression tests pass; DCO sign-off |
| **Tier 2** | Nightly / pre-release (self-hosted HIL, `B-03`) | Physical RTL-SDR Blog V4 @ `2.048` / `2.4 MSPS`, R828D HF upconverter sanity, gain curves, external reference parity | 60 min continuous soak, **0 dropped blocks**, bounded RSS; reference tool parity per [`COMPARE_REFERENCES.md`](./COMPARE_REFERENCES.md) |

## Running the Harness

```bash
# Tier 1 (CI-safe, no hardware required)
./benchmarks/run_benchmarks.sh --tier 1

# Synthetic decoder golden oracle (9/9, no hardware required)
cargo test -p cq-decoders --test rf_verification

# Tier 2 (self-hosted HIL runner with RTL-SDR Blog V4)
./benchmarks/run_benchmarks.sh --tier 2

# Reference tool comparison harnesses (dry-run; emits JSON per results_schema.json)
./benchmarks/run_benchmarks.sh --compare --dry-run
```

## Reference Comparison Scripts

Individual comparison scripts under `benchmarks/` implement the CLI protocols in
[`COMPARE_REFERENCES.md`](./COMPARE_REFERENCES.md) and emit JSON validated against
[`results_schema.json`](./results_schema.json) (JSON Schema draft 2020-12). Every run
explicitly records `measured: true|false` and `status: "measured"|"skipped"|"dry_run"|"error"`
so dry-run or skipped outputs can never be mistaken for real RF measurements.

- [`compare_wsjtx.sh`](./compare_wsjtx.sh) — FT8 / FT4 vs `WSJT-X` (`jt9`), supports `--mode ft8|ft4`, `--input`, `--snr-points`, `--output`, `--dry-run`.
- [`compare_direwolf.sh`](./compare_direwolf.sh) — APRS 1200 AFSK (WA8LMF TNC Test CD) vs `direwolf`, supports `--input`, `--sample-rate`, `--output`, `--dry-run`.
- [`compare_readsb.sh`](./compare_readsb.sh) — ADS-B 1090ES (Mode S DF17) vs `readsb` / `dump1090`, supports `--input`, `--cq-input`, `--ifile-type`, `--sample-rate`, `--output`, `--dry-run`.

When a reference binary, input fixture, or the `cq-sentinel decode --decoder/--input` CLI
is absent, scripts print `SKIP: <reason>` to stderr, emit `status: "skipped"` with
`measured: false` to stdout (or `--output`), and exit `0`.

## Fixture Integrity

External SigMF/WAV fixtures are pinned by SHA-256 in [`golden_manifest.json`](./golden_manifest.json).
Never commit large raw IQ files (`> 1 MB`) to git history; fetch them into `benchmarks/fixtures/`
(gitignored or cached by CI) and verify checksums before execution.
