# Reference Tool Comparison Protocols (`COMPARE_REFERENCES.md`)

> Reproducible protocols comparing CQ V2 clean-room decoders against industry reference implementations.
> **Zero fabricated numbers:** this document strictly separates what is **verified today** on synthetic golden oracle tests from what **awaits physical captures** (`B-03` in [`docs/USER_BLOCKERS.md`](../docs/USER_BLOCKERS.md)).

---

## 1. Status Summary: Verified Today vs Pending Physical Captures

| Protocol / Decoder | Verified Today (Synthetic Golden Oracle, CI) | Pending Physical Capture / Reference Parity (`B-03`) |
| :--- | :--- | :--- |
| **ADS-B (1090ES)** | **PASS** — `adsb_1090es_golden_oracle_with_cfo_and_short_frames` (DF17 callsign/CPR/velocity, 38 kHz CFO, 1-bit syndrome fix, DF11/DF4/DF5) | Real 1090 MHz `cf32_le` capture vs `readsb` / `dump1090` (valid CRC-24 frames/min) |
| **APRS (1200 AFSK)** | **PASS** — `aprs_1200_afsk_golden_oracle` (24 kHz & 48 kHz input, FCS-16, position parsing) | **WA8LMF TNC Test CD** vs `Dire Wolf` (total decoded frames) |
| **AIS (9600 GMSK)** | **PASS** — `ais_gmsk_9600_golden_oracle_types_1_and_5` (Types 1 & 5, MMSI/lat/lon/SOG/name/type) | Real VHF 161.975 / 162.025 MHz maritime capture (pending) |
| **ACARS (AM-MSK 2400)** | **PASS** — `acars_am_msk_golden_oracle` (ARINC-618 CRC-16, odd parity, reg/label/flight/text) | Real VHF airband capture (pending) |
| **CW Skimmer** | **PASS** — `cw_skimmer_multichannel_and_qrm_stress` (3 concurrent stations + +12 dB adjacent QRM 250 Hz away + impulsive QRN) | Real EA HF beacons (pending) |
| **POCSAG** | **PASS** — `pocsag_bch31_21_and_512_1200_2400_golden_oracle` (512/1200/2400 bps, BCH(31,21) 1-bit & 2-bit correction, 3-bit rejection, inverted polarity, auto-baud) | Real UHF paging capture (pending) |
| **FT8** | **PASS** — `ft8_ldpc_awgn_collision_and_watterson_fading` (AWGN sweep hard assertion at `-10.0 dB`; 2-station co-channel collision at 1500 Hz; Watterson 2-path fading @ `-8 dB`) | Exact `-15 / -18 / -19.0 / -21 dB` parity vs **`WSJT-X` (`jt9`)** on identical WAV/SigMF fixtures |
| **FT4** | **PASS** — `ft4_ldpc_costas_golden_oracle` (AWGN sweep hard assertion at `-10.0 dB`) | Exact sensitivity curve vs **`WSJT-X` (`jt9`)** on identical WAV/SigMF fixtures |
| **NOAA APT** | **PASS** — `noaa_apt_sync_a_and_b_scanline_assembly` (2400 Hz AM subcarrier, Sync A & B lock, `2080`-pixel scanlines) | Real 137 MHz pass capture vs **`SatDump`** (sync lock + calibrated PNG) |
| **Meteor-M2 LRPT** | Not yet in `rf_verification.rs` | `>= 95%` CADU count vs **`SatDump`** across `>= 5` real M2-3 / M2-4 passes |

All 9 synthetic tests live in [`crates/cq-decoders/tests/rf_verification.rs`](../crates/cq-decoders/tests/rf_verification.rs) and verify **0.0 dB regression** against the synthetic fixture suite ported from V1 (`SDRStudio/tests/rf_verification/rf_decoder_verify.cpp`).

To run them locally (no hardware required):

```bash
cargo test -p cq-decoders --test rf_verification
```

---

## 2. Reproducible Comparison Protocols (Tier 2 / External Captures)

When external fixtures are downloaded into `benchmarks/fixtures/` (gitignored) and their SHA-256 checksums are pinned in [`golden_manifest.json`](./golden_manifest.json), use the exact protocols below. Never commit raw IQ files `> 1 MB` to git.

### 2.1 `WSJT-X` (`jt9`) — FT8 & FT4

- **Input fixture:** Identical 12 kHz mono 16-bit PCM WAV files (`15.0 s` slots for FT8, `7.5 s` slots for FT4), covering:
  - AWGN sweep at `-15.0`, `-18.0`, `-19.0`, and `-21.0 dB` (SNR in 2500 Hz bandwidth)
  - Watterson 2-path HF fading (`1.0 Hz` Doppler spread, `2 ms` delay)
  - Real off-air HF slots from `EA4JGC` (`IM99UF`)
- **Reference command:**
  ```bash
  # FT8
  jt9 -8 -d 3 benchmarks/fixtures/ft8_slot.wav

  # FT4
  jt9 -5 -d 3 benchmarks/fixtures/ft4_slot.wav
  ```
- **CQ command (once fixture runner is wired to `cq-sentinel decode`):**
  ```bash
  cq-sentinel decode --decoder ft8 --input benchmarks/fixtures/ft8_slot.wav --json
  cq-sentinel decode --decoder ft4 --input benchmarks/fixtures/ft4_slot.wav --json
  ```
- **Metrics recorded:** decoded message count per slot, false-positive count (invalid call/grid), minimum SNR decoded (2500 Hz ref BW).
- **Acceptance gate:** `0.0 dB` sensitivity regression vs golden oracle; publish exact delta vs `jt9` at each SNR point.

### 2.2 `Dire Wolf` — APRS 1200 AFSK (WA8LMF TNC Test CD)

- **Input fixture:** Classic **WA8LMF TNC Test CD** Track 01 (and Track 02 for de-emphasis/HF stress), 48 kHz mono 16-bit PCM WAV.
- **Reference command:**
  ```bash
  direwolf -r 48000 -B 1200 -q h -q d -a 0 -t 0 - < benchmarks/fixtures/wa8lmf_track01.wav \
    | grep -c '^\[0\]'
  ```
- **CQ command:**
  ```bash
  cq-sentinel decode --decoder aprs --input benchmarks/fixtures/wa8lmf_track01.wav --json
  ```
- **Metrics recorded:** total valid AX.25 FCS-16 frames decoded, unique source callsigns, exact diff of frames decoded by one tool and missed by the other.
- **Acceptance gate:** `decoded_frames >= direwolf_decoded_frames` (or publish exact shortfall openly).

### 2.3 `readsb` / `dump1090` — ADS-B 1090ES

- **Input fixture:** Identical `2.048 MSPS` `cf32_le` (or `cu8` converted identically from the same SigMF recording) capture at `1090.0 MHz`, pinned by SHA-256 in `golden_manifest.json`.
- **Reference command:**
  ```bash
  readsb --ifile benchmarks/fixtures/adsb_1090_sample.cu8 \
    --ifile-type cu8 --fix --stats --quiet
  ```
- **CQ command:**
  ```bash
  cq-sentinel decode --decoder adsb --input benchmarks/fixtures/adsb_1090_sample.sigmf-meta --json
  ```
- **Metrics recorded:** valid CRC-24 DF17 frames/min, DF11/DF4/DF5 count, unique ICAO addresses, CPR position pairs resolved, single-bit syndrome recoveries (clearly reported separately from 0-bit CRC frames).
- **Acceptance gate:** `valid_crc_frames_per_min >= reference` on identical IQ input.

### 2.4 `SatDump` — NOAA APT & Meteor-M2 LRPT

- **Input fixture:**
  - **NOAA APT:** Real `137.1 / 137.62 / 137.9125 MHz` pass recorded as SigMF (`cf32_le` or `cu8`).
  - **Meteor-M2 LRPT:** `>= 5` real M2-3 / M2-4 passes at `137.9 MHz` (QPSK `72k` / `80k`), recorded as SigMF.
- **Reference command:**
  ```bash
  # NOAA APT
  satdump noaa_apt baseband benchmarks/fixtures/noaa_pass.cf32 \
    /tmp/satdump_noaa_out --samplerate 2048000 --baseband_format cf32

  # Meteor-M2 LRPT (M2-3 / M2-4)
  satdump meteor_m2-x_lrpt baseband benchmarks/fixtures/meteor_pass.cf32 \
    /tmp/satdump_meteor_out --samplerate 2048000 --baseband_format cf32
  ```
- **CQ command:**
  ```bash
  cq-sentinel decode --decoder noaa-apt --input benchmarks/fixtures/noaa_pass.sigmf-meta
  cq-sentinel decode --decoder meteor-lrpt --input benchmarks/fixtures/meteor_pass.sigmf-meta
  ```
- **Metrics recorded:**
  - **NOAA APT:** Sync A / Sync B lock rate, missing/garbled scanlines, side-by-side PNG output.
  - **Meteor-M2 LRPT:** total valid CADUs (excluding duplicate frames), decoded image lines, side-by-side RGB composite PNGs.
- **Acceptance gate:** `cadu_count >= 0.95 * satdump_cadu_count` across `>= 5` real M2-3 / M2-4 passes.

---

## 3. Reporting Rules

1. **Always include** fixture filename, SHA-256, sample rate, sample format, reference tool version, and exact CLI flags.
2. **Never extrapolate** synthetic AWGN scores into real-world off-air claims.
3. **Never publish** placeholder or estimated metrics — mark pending captures explicitly as `pending (B-03)`.
