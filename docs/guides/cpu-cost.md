# CPU cost, and what fits on a Raspberry Pi

**Measured** on an Oracle aarch64 server (Neoverse-N1, 2 cores), 2026-12-27; ADS-B again on
2026-12-29, after it was made cheaper (see "ADS-B, before and after").
**Every Raspberry Pi figure below is an estimate.** Nothing was run on a Pi.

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
| Meteor LRPT | real off-air recording | 108 (107-109) | 16 % | 36 % |
| Meteor LRPT | noise | 58 (58-59) | 9 % | 19 % |
| FT4 | 1 signal | 65 (65-65) | 10 % | 21 % |
| FT4 | noise | 68 (67-70) | 10 % | 22 % |
| LoRa | real hardware capture | 63 (62-64) | 9 % | 21 % |
| FT8 | 20 signals per slot | 61 (61-62) | 9 % | 20 % |
| FT8 | 1 signal | 52 (52-53) | 8 % | 17 % |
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
