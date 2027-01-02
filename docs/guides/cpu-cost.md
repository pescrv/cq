# CPU cost, and what fits on a Raspberry Pi

**Measured** on an Oracle aarch64 server (Neoverse-N1, 2 cores), 2026-12-27; ADS-B again on
2026-12-29, after it was made cheaper (see "ADS-B, before and after").
**Every Raspberry Pi figure below is an estimate.** The benchmark script itself was not run on a Pi. (Separately, CQ has been field-run on a Raspberry Pi 3B — as an `rtl_tcp` IQ source feeding a NAS, and running a local 32-bit `armhf` build of `cq-sentinel` for FM repeater sweeps — but those runs were not controlled CPU benchmarks. One measured point, 2027-01-02: the released `v0.1.0-alpha.2` `armhf` binary took 16 s to decode a 4 s, 2.4 MS/s ADS-B recording on a Pi 3B that was also running its usual receiver services, at reduced priority.)

## Summary (estimates for the Pi)

- **`serve` with waterfall and audio** is light: about 5-9 % of one core here, so roughly
  8-14 % on a Pi 5 and 17-30 % on a Pi 4.
- **Four of the cheaper decoders** (APRS, POCSAG, ACARS, FT8) on top: 15-21 % here, about
  23-31 % on a Pi 5 and 50-70 % on a Pi 4, spread over several threads. Fits both.
- **Meteor LRPT, LoRa, FT4, FT8** fit both, one core each at most about 40 % on a Pi 4.
- **ADS-B** takes 13-14 % of a core here (offline, per second of signal), so roughly 20 %
  on a Pi 5 and **45 % on a Pi 4**. It is now expected to keep up on a Pi 4. No estimate
  is made for a Pi 3B+ (Cortex-A53): the factors below do not cover it.

## Measured: decoders

`decode --input`, CPU time (user+sys) per second of signal, 5 runs, 1.024 MS/s unless
noted. It includes reading the file, the channel filter, the demodulator and the decoder.
10 ms per second is 1 % of one core.

| decoder | input | ms/s median (min-max) | Pi 5 est. | Pi 4 est. |
|---|---|---|---|---|
| ADS-B, 2.048 MS/s (2026-12-29) | published DF17 frame, 500/s | 138 (138-144) | 21 % | 46 % |
| ADS-B, 2.048 MS/s (2026-12-29) | noise | 133 (132-134) | 20 % | 44 % |
| Meteor LRPT (2026-12-29) | real off-air recording | 80 (80-80) | 12 % | 26 % |
| Meteor LRPT (2026-12-29) | noise | 35 (35-35) | 5 % | 12 % |
| FT4 (2026-12-29) | 1 signal | 32 (31-32) | 5 % | 10 % |
| FT4 (2026-12-29) | noise | 32 (32-32) | 5 % | 10 % |
| LoRa (2026-12-29) | real hardware capture | 44 (44-44) | 7 % | 15 % |
| LoRa (2026-12-29) | noise | 42 (42-46) | 6 % | 14 % |
| FT8 (2026-12-29) | 20 signals per slot | 57 (56-57) | 8 % | 19 % |
| FT8 (2026-12-29) | 1 signal | 46 (46-47) | 7 % | 15 % |
| FT8 (2026-12-29) | noise | 33 (32-34) | 5 % | 11 % |
| VOR | noise | 34 (34-34) | 5 % | 11 % |
| DMR | noise | 33 (32-33) | 5 % | 11 % |
| NOAA APT | noise | 24 (24-24) | 4 % | 8 % |
| AIS | noise | 22 (22-23) | 3 % | 7 % |
| APRS | `gen_packets`, 25 frames decoded | 18 (18-19) | 3 % | 6 % |
| APRS, 2.048 MS/s | noise | 33 (33-33) | 5 % | 11 % |
| ACARS, POCSAG, CW | noise | 18 (18-18) | 3 % | 6 % |

Doubling the sample rate roughly doubles the cost of the narrow-band decoders (see APRS),
because most of it is filtering the wide input down.

## ADS-B, before and after

Same host (Neoverse-N1, 2 cores; **nothing was run on a Pi**), 2026-12-29. "Before" is
commit `d756421`. Release binaries, the two run alternately on the same files. Load average
was 2-8 because other builds ran on the host.

Offline `decode --input`, CPU ms per second of signal, median (min-max) of 5 runs:

| input | before | after | messages, before and after |
|---|---|---|---|
| `adsb-dublin`, real, 2.4 MS/s, 10 s | 458 (456-461) | 142 (141-143) | 4661 |
| `adsb-indoor`, real, 2.4 MS/s, 4 s | 465 (464-467) | 140 (139-141) | 61 |
| published DF17 frame, 500/s, 2.048 MS/s | 441 (439-442) | 138 (138-144) | 14985 |
| noise, 2.048 MS/s | 447 (447-450) | 133 (132-134) | 0 |

Live `serve` with ADS-B enabled and one waterfall client, percent of one core, median
(min-max) of 5 windows of 10 s:

| source | process before | process after | decoder thread before | decoder thread after |
|---|---|---|---|---|
| `adsb-dublin` looped, 2.4 MS/s | 58.4 (53.6-61.5) | 24.8 (24.6-25.0) | 46.7 | 14.2 |
| DF17 frames, 2.048 MS/s | 53.7 (47.0-61.5) | 23.3 (21.4-25.1) | 44.8 | 14.5 |
| noise, 2.048 MS/s | 52.7 (49.9-56.5) | 21.5 (21.5-21.7) | 45.4 | 13.4 |

The decoder thread includes the resampling to 4 MS/s. The "before" run on `adsb-dublin`
dropped 6 decoder blocks; the runs behind the "after" figures dropped none. One earlier
"after" run on the DF17 frames, at load average about 8, dropped blocks and was repeated.

**Decoded messages.** On both real recordings the JSON output is byte-identical before and
after. Both were also resampled (linearly) to 2.0, 2.048, 2.56 and 3.2 MS/s and, at those
rates and at 2.4, given added noise (standard deviation 0, 3 and 8 counts of 255 per
component): in 30 cases no frame was lost, 27 outputs were byte-identical and 3 had one
frame more.

What changed: the preamble and bit tests read one precomputed sum per chip instead of
adding the samples at every position; positions that fail the pulse-and-gap shape are found
by a vectorized pass and skipped; a candidate with an unsupported downlink format is dropped
after 5 bits; and the resampler to 4 MS/s stores the few filter phases that a ratio such as
5/3 visits, instead of interpolating between 64.

## Meteor LRPT, FT4, LoRa and FT8, before and after (P2)

Same host (`oracle-server`, Neoverse-N1, 2 cores; **NOT measured on a Raspberry Pi 3B+ or
any other Pi**), 2026-12-29. "Before" is commit `12a5e66` (3 runs), "after" is this branch
(5 runs). Load average was 1.3-2.2 on 2 cores.

Offline `decode --input`, CPU ms per second of signal, median (min-max):

| decoder | input | rate MS/s | before (3 runs) | after (5 runs) | delta | messages |
|---|---|---|---|---|---|---|
| Meteor LRPT | real off-air (`slice120_1024000sps.cu8`) | 1.024 | 107.4 (107.0-108.5) | 79.9 (79.8-80.4) | -25.6 % | 107 (byte-identical) |
| Meteor LRPT | noise | 1.024 | 57.3 (57.1-57.8) | 35.2 (35.1-35.2) | -38.6 % | 0 |
| FT4 | `ft4code` keyed, 4 slots | 1.024 | 63.2 (63.0-63.3) | 31.5 (31.4-31.5) | -50.2 % | 4 (byte-identical) |
| FT4 | noise | 1.024 | 65.8 (65.6-65.9) | 31.8 (31.8-31.8) | -51.7 % | 0 |
| LoRa | `gr-lora_sdr` USRP capture | 1.000 | 62.0 (61.8-62.0) | 44.0 (43.9-44.3) | -29.0 % | 40 (byte-identical) |
| LoRa | noise | 1.024 | 60.9 (60.7-61.7) | 41.7 (41.6-46.2) | -31.5 % | 0 |
| FT8 | `ft8sim`, 4 slots | 1.024 | 53.7 (53.7-54.2) | 45.9 (45.6-46.8) | -14.5 % | 4 (identical, ±1 dB SNR) |
| FT8 | 20 `ft8sim` stations/slot, 4 slots | 1.024 | 61.2 (61.0-61.4) | 56.6 (56.3-57.4) | -7.5 % | 80 (identical, ±1 dB SNR) |
| FT8 | noise | 1.024 | 37.5 (37.5-37.7) | 32.7 (32.4-33.7) | -12.8 % | 0 |

What changed:

- **Front end (`crates/cq-sentinel/src/frontend.rs`)**: enabled `Channelizer::exact_phases()`
  for `meteor-lrpt`, `lora`, `ft4`, and `ft8` (previously only `adsb`), avoiding 64-phase linear
  interpolation for small-integer rate ratios (e.g. 1.000→0.125 MS/s, 1.024→0.288 MS/s,
  1.024→0.012 MS/s).
- **LDPC belief propagation (`ft8_common.rs`)**: cached variable-node beliefs and switched
  check-to-variable updates to prefix/suffix products; replaced libm `tanhf`/`atanhf` with
  inline `fast_tanh` (Padé `[7/6]`) and `fast_atanh` (IEEE-754 bit-extracted `ln`).
- **FT4 (`ft4.rs`)**: paired two real blocks per complex FFT (halving 1152-point transforms)
  and vectorized Costas candidate scoring with contiguous row buffers.
- **FT8 (`ft8.rs`)**: reused `bb_buf` across candidate baseband demodulations and fused the
  8-tone row accumulation in `find_ft8_candidates`.
- **Meteor LRPT (`oqpsk.rs`, `sync.rs`)**: replaced per-sample `sin_cos()`/`% TAU` with a
  renormalized complex phasor NCO, switched `Tracker::history` from `VecDeque` to a flat `Vec`
  with cursor, trimmed `Acquisition::line` to `block_len` and cached the midpoint refinement
  score, and converted `Framer::correlate` to `i32` integer dot products computing both swap
  orientations in one pass.
- **LoRa (`lora.rs`)**: added a precomputed exact-ratio FIR fast path in `ChipResampler` for
  direct callers resampling integer multiples of the chip rate (not on the `cq-sentinel decode`
  path at 125 kHz).

## Measured: `serve`

Release binary, `rtl_tcp://` source (a local fake server pacing a file), one WebSocket
client doing what Studio does (`SYNC` at 10 Hz, audio if listed). CPU of the `serve`
process only, percent of one core, median (min-max) of 5 windows of 10 s.

| scenario | 1.024 MS/s | 2.048 MS/s | RSS MiB |
|---|---|---|---|
| source only, no client | 5.1 (5.1-5.4) | 7.4 (7.3-7.5) | 8 |
| + waterfall | 5.2 (5.0-5.3) | 7.6 (7.5-7.7) | 7 |
| + NFM audio | 5.4 (5.2-6.1) | 7.9 (7.8-8.0) | 7 |
| + WFM audio | 6.8 (6.6-7.0) | 9.0 (8.9-9.2) | 8 |
| waterfall, NFM, APRS + POCSAG + ACARS + FT8 | 15.4 (12.6-16.5) | 20.5 (20.2-23.2) | 18 |
| waterfall, NFM, ADS-B + Meteor + DMR + FT8 (with the earlier ADS-B) | | 70 (67-70) | 32 |
| waterfall, Meteor on the real recording | 15.6 (15.4-15.8) | | 12 |

The DSP thread computes the spectrum (50 per second) whether or not anybody watches, so a
waterfall client adds almost nothing. The history thread (signal detection) costs 0.6 % at
1.024 MS/s and 1.2 % at 2.048 MS/s.

In one run of "+ NFM audio" at 1.024 MS/s, 6 audio chunks (120 ms) were dropped. Two
repeats of that case dropped none; the NFM row above comes from those (10 windows).

## How the Pi figures were estimated

Host time multiplied by **1.5 for a Pi 5** (Cortex-A76, 2.4 GHz) and **3.3 for a Pi 4**
(Cortex-A72), from single-core Geekbench 6 scores:

- Pi 4: 340, Pi 5: 764, Geekbench 6.2,
  [Raspberry Pi's own benchmarks](https://www.raspberrypi.com/news/benchmarking-raspberry-pi-5/).
- Oracle Ampere A1 (Neoverse-N1): about 1070-1130 in uploads to
  [Geekbench Browser](https://browser.geekbench.com/v6/cpu/787932), various 6.x versions.
  These come from a search summary of other people's runs, not from this server.

That gives 1.4-1.5 and 3.1-3.3. The other single-threaded tests in the same Raspberry Pi
article put the Pi 5 at only 1.5-2.2 times the Pi 4, so treat each estimate as **±30 %**.
Geekbench is not this workload. CQ spends its time in vectorised floating-point filters,
where the Pi 4 may do worse than the factor says.

Also not covered by the factor:

- A Pi under sustained load throttles without adequate cooling.
- A dongle on USB costs CPU that a local `rtl_tcp` socket does not show in the same way.
- `rtl_tcp` itself, a browser running Studio, or anything else on the Pi.
- FT8 decodes a whole slot in one burst. The crowded slot here needs roughly 0.7 s of CPU
  on this host (derived, not timed by itself), so about 2 s on a Pi 4, close to the 2.5 s
  of IQ that a decoder can queue.

## Limits of these measurements

- The host was not idle: a `cq-sentinel serve --device sim` demo used about half a core
  throughout, other agent sessions ran, and builds of another branch ran at times. Load
  average was 1.6-4.5 on 2 cores. Per-process CPU time is used, but contention for cache
  can still raise it.
- Only APRS, FT4, FT8, LoRa, ADS-B and Meteor had a signal to decode. The FT8 and APRS
  signals come from WSJT-X and Dire Wolf; FT4 uses WSJT-X's symbols keyed by the script;
  ADS-B is one published frame repeated, not real traffic. For the other decoders the cost
  with traffic is unknown.
- NOAA APT, VOR and the rest were not measured live one by one.
- Power, temperature and memory bandwidth were not measured.

## Reproducing

Needs Linux, numpy, `/usr/bin/time`, the reference tools and the recordings (not in the
repository; see the paths at the top of the script).

```bash
cargo build --release -p cq-sentinel
python3 scripts/measure_cpu.py --binary "$CARGO_TARGET_DIR/release/cq-sentinel"
```

It takes about 25 minutes. On a Pi, `--skip-offline` or `--skip-live` runs one half; the
results would replace the estimates above.
