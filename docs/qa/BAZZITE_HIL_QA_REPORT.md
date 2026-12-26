# Bazzite Hardware-in-the-Loop (HIL) QA Report

- **Date:** 2026-12-26
- **Baseline commit:** `23f499e` (`main`)
- **Target host:** Bazzite (`pablo@192.0.2.20`, Linux `x86_64`)
- **Toolchain:** `rustc 1.100.1`
- **Physical SDR hardware:** `RTLSDRBlog, Blog V4L, SN: 00000001` (`0bda:2838`)

> **Correction note, 2026-12-26** (from the [audit](WAVE_1_31_AUDIT.md)). The observations below are kept as recorded; some were overstated.
>
> - **`tune` (row 4):** every mode used a 12.5 kHz NFM channel, so "WFM" was demodulated at 64 kHz, too narrow for broadcast FM. The WAV shows that samples were captured, not that FM audio was demodulated correctly.
> - **`mcp` (row 9):** the MCP server only uses the simulator. This check never touched RF.
> - **`watch` (row 8):** `watch` reads no samples and its ticks are simulated. This check never touched RF.
> - **`record`, `serve` (rows 7, 10):** neither had a `--device` path in use at this baseline (see bug 3 for `record`), so these ran on the simulator, not the dongle.
> - **`sat` (row 6):** passes are predicted from the TLE epoch (January 2025), not from the current time.

## Build & Test Baseline

| Metric | Result |
| --- | --- |
| Release binary | `target/release/cq-sentinel` |
| Release compile time | `26.21s` |
| Native binary size | `4.2 MB` (single native binary) |
| Workspace test suite (`cargo test --workspace`, Linux `x86_64`) | **293/293 passed** (Wave 20 baseline) |

## CLI Subcommand Verification (`10/10` Tested)

| # | Subcommand / Mode | Live Hardware / Input | Verified Result |
| --- | --- | --- | --- |
| 1 | `doctor --json` / `doctor --fix --json` | Local Bazzite host + USB | `healthy: true`; `usb_sdr_devices: pass` (`RTL-SDR Blog V4 (0bda:2838)`); `linux_udev_rules: pass`; `linux_dvb_blacklist: pass`; `engine_selftest: pass` |
| 2 | `spectrum` | LIVE `rtl_tcp://127.0.0.1:1234`, `100 MHz FM` | Noise floor `-37.29 dBFS`, `8` peaks, top peak **`99.904 MHz`** @ `-12.08 dBFS`, `+25.21 dB` SNR |
| 3 | `scan` | LIVE `rtl_tcp://127.0.0.1:1234`, `98–102 MHz` | Auto-ID **`WFM`** @ `98.18%` confidence (`37.39 dB` SNR, `1.898 MHz` OBW) |
| 4 | `tune` | LIVE `rtl_tcp://127.0.0.1:1234`, `99.9 MHz WFM`, `1.0s` | Wrote `126K` real WAV (`64,000` frames @ `64 kHz`) |
| 5 | `decode --decoder adsb` | Real 5s OTA `1090 MHz @ 2.000 MSPS` | **`120` valid frames**, `87` DF11/4/5, `5` CPR positions over Valencia (`39.359°N, 0.032°E` / `39.581°N, -0.183°E`), **`RYR85UZ`** (`4D22B4`, `471 kt`, heading `227°`) |
| 6 | `sat --json` | SGP4 + Doppler | `NOAA 19`, `21` points |
| 7 | `record` | Local capture | SigMF v1.0.0 (`4.0M` `.sigmf-data` + `264B` `.sigmf-meta`) |
| 8 | `watch` | 3 ticks | JSONL log (`started` / `stopped`) |
| 9 | `mcp` | MCP server | `14` tools; RX-only guard blocks real RF TX |
| 10 | `serve` + `rigctl` | WS `:15259` + `rigctl :14532` | `f`/`F`/`m` verified; `safetyMode: rx_only` |

## Real Bugs Caught & Remediation Status

1. **`BrokenPipe` panic (exit `101`) when piping `--json | head`** — being fixed in `W21-1`.
2. **Missing `--rate` alias on `spectrum`/`scan`/`tune`/`record`/`watch`** — being fixed in `W21-1`.
3. **`record` and `watch` missing `--device` flag** — `W21-1` / follow-up.
4. **Upstream `librtlsdr` 2.0.1 `rtl_tcp` aborts on `SIGINT`/`SIGTERM` with `usbi_mutex_lock` assertion** — motivates native static `hw-rtlsdr-c` (`rtl-sdr-blog` + `libusb-1.0`).

## Not Yet Verified

The following items were **not** executed or verified in this run:

- 60-minute `2.048 MSPS` zero-dropout soak (`v0.1` gate)
- Native `--features hw-rtlsdr-c` build
- ≥5 real Meteor-M2 3/4 passes vs SatDump (`≥95%` CADU parity)

## CQ Studio Hub Deployment

- **URL:** `https://hub.pabloescriva.com/cq-studio/`
- **Status:** `HTTP/2 200`
- **Bundle:** `85 KB` gzipped bundle
- **Configuration:** `base: "./"`, safe `?ws=` resolution
