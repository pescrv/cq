# RF Verification & Golden Oracle

The goal: no unverified DSP. Decoder ports and DSP optimizations should be gated by reproducible benchmarks against reference tools. That gate is not running yet.

## Current Verification Status (2026-12-27)

Three levels of evidence are kept apart. A result at one level says nothing about the next.

1. **On air:** CQ processed a live signal from the dongle.
2. **Off-air recording:** CQ processed a recording of a real transmission.
3. **Generated:** synthetic I/Q, the simulator, or a fake `rtl_tcp` server.

Hardware sessions used a Bazzite host with an RTL-SDR Blog V4 behind `rtl_tcp` (which reports an R820T tuner).

### On air (2026-12-26 and 2026-12-27)

| What | Result |
| :--- | :--- |
| ADS-B (1090 MHz) | **Received.** 406 messages in the 2026-12-27 night survey (`serve`); 120 frames in a 5 s capture on 2026-12-26 ([HIL report](qa/BAZZITE_HIL_QA_REPORT.md)) |
| Soak (`serve` over `rtl_tcp`) | **4.5 h** (02:32 to 07:00 CET): 0 dropped blocks (DSP, decoder, audio), no audio gap over 200 ms (worst 85 ms), RSS 8.5 to 9.0 MB, at 2.048 MSPS, so the `2.048 MSPS` gate below is not shown to be met |
| AIS, APRS, ACARS, POCSAG | **Not verified.** About 27 min each, no signal above the 15 dB threshold, no messages. This says nothing about the decoders, neither good nor bad |
| Meteor-M N2-3 pass, max. elevation 74°, 137.9 MHz | **Nothing received.** 15 min recorded: no energy above the noise floor in the channel, 0 frames live and offline. An FM station came in after the same restart-and-tune sequence, so tuning and gain were applied. Cause not verified; the antenna or its placement is suspected (N2-3 may also not have been transmitting on that frequency) |
| Satellite imagery from a live pass | **Not verified** |
| Studio activity-tab decoders, DC-spike offset (W38-6) | **Not verified** on air |

### Off-air recordings

| What | Result |
| :--- | :--- |
| Meteor-M N2-4 LRPT, project capture of 2026-12-26 | 120 s: one picture per channel, over 99.9% of the pixels SatDump also received within 2 grey levels ([fixture notes](../crates/cq-decoders/tests/fixtures/meteor/README.md)). The orchestrator log records 3,860 RS-valid CADUs from the full 15 min file; no whole-pass comparison with SatDump is published, and the `≥95%` over 5 passes gate of [RFC 0001](rfcs/0001-meteor-m2-lrpt.md) is not met |
| Meteor-M N2-4 LRPT, third-party recording (0.92 s, in CI fixtures) | Same frames as SatDump |
| LoRa, third-party CC0 recording of an RN2483 (SF7, 125 kHz) | Decodes; symbols also match EPFL `gr-lora_sdr` for SF7 to SF12 and CR 4/5 to 4/8 ([fixture notes](../crates/cq-decoders/tests/fixtures/lora/README.md)) |

### Generated signals

Decoder test vectors in `cq-decoders` (`rf_verification`, the "golden oracle") come from our own encoders. They are **self-consistency tests**: they cannot catch a misunderstanding shared by encoder and decoder. `cq-sentinel/tests/decode_iq.rs` puts payloads from independent generators and published frames on I/Q.

### Independent results

| Decoder | Independent generator | Result |
| :--- | :--- | :--- |
| APRS | Dire Wolf `gen_packets` | 4/4 as audio and as off-centre I/Q; **65/100** (audio) on the `-n 100` rising-noise file (Dire Wolf: 72) |
| AIS | Published messages, separate encoder | 3/3 on both channels, positions correct |
| ADS-B | Published frames as I/Q | 2/2 |
| POCSAG | Separate encoder, checked with `multimon-ng` | Decodes from FM I/Q at all three speeds |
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

| Item | State | Evidence level and limits |
| :--- | :--- | :--- |
| ADS-B | **Works on air** | See above; no frame-rate comparison with `readsb` |
| FT8 | **Works on generated signals** | Tables above; fading and `jt9` parity not measured |
| APRS | **Partial** | Generated only; below Dire Wolf on the noisy file; WA8LMF Test CD not run |
| AIS, POCSAG | **Generated only** | Nothing received on air |
| ACARS, CW, VOR, NOAA APT | **Partial** | Our own generated I/Q; no real signal decoded |
| DMR | **Partial** | Our own encoder only |
| LoRa | **Works on an off-air recording (SF7/125 kHz)** | Not tried on air; implicit headers, SF5/6, inverted IQ, 250/500 kHz untested. Sync word `0x12` by default, `0x34`, others or `any` on request |
| Meteor LRPT | **Works on off-air recordings (72k)** | No picture from a live pass; 80k mode and weak signals synthetic only; no geometric correction or calibration |
| `decode` on I/Q, `tune` | **Works on generated signals** | One channelizer and audio chain for every receiver (`cq-dsp::Channelizer`, `cq_engine::AudioChain`) |
| NFM impulse blanker | **Works on generated signals** | Runs on the input rate, ahead of the channel filter. Without impulses, SINAD is the same with and without it from -3 dB CNR to a clean signal; with 21 µs pulses it recovers up to 39 dB (`cargo run --release -p cq-dsp --example nfm_sinad`). Not tried against real impulse noise on air |
| USB hang in `rtl_tcp` | **Handled on generated signals** | On 2026-12-27 a USB hub reset left `rtl_tcp` with a dead device handle; `serve` did not detect it. `serve` now reports a source that delivers nothing and reconnects (fake `rtl_tcp` tests). Not repeated on hardware; `rtl_tcp` itself may still need a restart |
| Physical RTL-SDR with native `rtlsdr://` | **Not verified** | Rust driver in the default build (`hw-rtlsdr-c` selects `librtlsdr`); never run on a dongle |
| Hot-path zero allocation | **Works** | `cq-dsp` `zero_alloc` test, run locally |
| Comparisons vs `jt9`, `direwolf`, `readsb`, `satdump` | **Partial** | Only the results above (Dire Wolf on audio, SatDump on Meteor recordings); the `benchmarks/` scripts have no published measurements |
| CI | **Not running** | GitHub Actions disabled (billing); checks run locally |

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
