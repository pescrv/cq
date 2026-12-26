# CQ

**Single-binary Rust SDR engine (`CQ Sentinel`) and cross-platform workstation (`CQ Studio`).**

CQ aims to replace fragile chains of `rtl_sdr` + `ffmpeg` + `satdump` + Python glue + headless OpenGL plugins with one native binary (`cq-sentinel`, target ~15 MB), designed for real radio hardware, deterministic CLI pipelines, autonomous monitoring, safe RX-only MCP automation, and **CQ Studio** (Tauri v2 desktop UI).

> Status: **private pre-release (`pescrv/cq`)**. The DSP and decoder libraries are largely real; much of the product layer that joins them still answers `ok` without doing the work. See [Current status](#current-status) and the [audit](docs/qa/WAVE_1_31_AUDIT.md) (commit `89fced2`).

## Family Overview

| Component | Name | Role | License |
| :--- | :--- | :--- | :--- |
| CLI / Daemon / MCP | **CQ Sentinel** (`cq-sentinel`) | Native binary for `doctor`, `spectrum`, `tune`, `scan`, `decode`, `sat`, `record`, `watch`, `mcp`, `serve` | `AGPL-3.0-or-later` |
| Desktop UI | **CQ Studio** | Tauri v2 + React 19 workstation backed directly by `cq-sentinel serve` ([`apps/cq-studio/`](apps/cq-studio/README.md), web preview at [`cq-studio.pabloescriva.com`](https://cq-studio.pabloescriva.com/); native Tauri bundling pending) | `AGPL-3.0-or-later` |
| Wire & Schema Spec | `cq-protocol` | Binary frames (`SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG`), Bridge RPC, Thin-Stream, and MCP JSON schemas | `MIT OR Apache-2.0` |

## Current status

State at `89fced2`. Evidence codes (A1–A14) refer to the [audit](docs/qa/WAVE_1_31_AUDIT.md).

| Area | State | Evidence |
| :--- | :--- | :--- |
| `spectrum`, `scan`, `record` | **Works** | Read real samples from the selected device. `scan` covers the whole range or fails with a message; `record` stops at 60 s |
| `doctor` | **Works** | Run on Bazzite ([HIL report](docs/qa/BAZZITE_HIL_QA_REPORT.md)); `--fix` is a dry run |
| ADS-B decoder | **Works** | Real 1090 MHz capture (HIL report) |
| APRS, AIS, POCSAG decoders | **Works on generated signals** | Off-centre I/Q, checked with independent generators or readers; not yet with off-air recordings |
| FT8, FT4 decoders | **Partial** | I/Q and audio; weak signals missed, see independent results below |
| ACARS, CW, VOR, NOAA APT | **Partial** | Decode our own generated I/Q. APT also emits lines from pure noise, some marked `synced` |
| DMR, LoRa | **Partial** | Only tested with our own encoders; LoRa is SF7/125 kHz and probably cannot read real packets |
| Meteor LRPT | **Not yet** | Recovers no frame even from a clean synthetic signal |
| `decode` from I/Q or `--device` | **Works** | One front end tunes, filters and demodulates for each decoder; streams for the whole duration. Live path tested with a fake `rtl_tcp`, not yet on the dongle |
| `tune` | **Works on generated signals** | Bandwidth per mode, 48 kHz audio |
| `serve` waterfall, meters, audio | **Works on generated signals** | One capture thread, 48 kHz audio of the selected VFO. A retune shows up in about 60 ms with a mock `rtl_tcp`; not yet run on the dongle |
| `serve` decoders, images | **Not yet** | Enabling a decoder returns an error; no `SIMG` is sent (A2, A14) |
| `serve` recording, replay, SigMF, source select | **Works on generated signals** | Real WAV and SigMF files in the data directory; anything unsupported returns an error |
| `rigctl` server | **Works on generated signals** | `f`/`F`/`m` exercised (HIL report); `STRENGTH` is the measured level |
| `mcp` | **Not yet** | Never touches hardware. Tools that do nothing say "not implemented"; survey and identify are labelled simulated (A4) |
| `watch` | **Not yet** | Opens the device but reads no samples; ticks are simulated (A8) |
| `sat` | **Works** | Predicts from now with your `--tle`; matches the reference `sgp4` library. Old elements are flagged or refused |

Decoder test vectors in `cq-decoders` (`rf_verification`, the "golden oracle") come from our own encoders. They are **self-consistency tests**: they cannot catch a misunderstanding shared by encoder and decoder. Results against independent generators (audit):

| Decoder | Independent generator | Result |
| :--- | :--- | :--- |
| APRS | Dire Wolf `gen_packets` | 4/4 as audio and as off-centre I/Q; **65/100** (audio) on the `-n 100` rising-noise file, where Dire Wolf gets 72 |
| AIS | Published messages, separate encoder | 3/3 on both channels, positions correct |
| ADS-B | Published frames as I/Q | 2/2 |
| FT8 | WSJT-X `ft8sim` | 10/10 at 0, -10 and **-15 dB**; **2/10 at -18 dB**; 0/10 at -20 dB. `CQ PJ4/K1ABC` and free text not decoded |

## CLI

**Without `--device`, everything runs on the built-in simulator.** For a physical RTL-SDR, run `rtl_tcp` and pass `--device rtl_tcp://127.0.0.1:1234`. Other URIs: `sim`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`.

```bash
cq-sentinel doctor --json
cq-sentinel spectrum --freq 100000000 --device rtl_tcp://127.0.0.1:1234 --json
cq-sentinel scan --start 144000000 --end 146000000 --device rtl_tcp://127.0.0.1:1234 --json
cq-sentinel record --freq 144800000 --duration 5 --output capture --device rtl_tcp://127.0.0.1:1234
cq-sentinel tune --freq 145775000 --mode nfm --output out.wav --device rtl_tcp://127.0.0.1:1234
cq-sentinel decode --decoder aprs --input packets.wav --json
cq-sentinel decode --decoder ais --device rtl_tcp://127.0.0.1:1234 --duration-ms 60000
cq-sentinel decode --list
cq-sentinel sat --tle current.txt --hours 24 --json
cq-sentinel watch --ticks 3 --json          # simulated ticks
cq-sentinel mcp                             # stdio only, simulator only
cq-sentinel serve --port 5259 --device rtl_tcp://127.0.0.1:1234 --freq 100000000
```

Planned, not implemented: `watch --config`, `scan --band`, `sat predict`, positional ranges or decoder names, `bench`, MCP over HTTP, OGG/Opus output, native USB (`hw-rtlsdr-c`).

## Architecture

```text
  CLI / TUI       MCP (RX-only)      watch (SGP4)        CQ Studio (Tauri v2)
      \                |                  |                       /
       +---------------+------------------+----------------------+
                       |  in-process or WebSocket (Thin-Stream 80-300 KB/s)
                 [cq-protocol]  (MIT OR Apache-2.0)
                       |
                 [cq-engine]    DeviceArbiter (P0..P4 leases + VfoSlice + multi-dongle)
                /      |      \
         [cq-dsp]   [cq-hw]   [cq-decoders]
```

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the full design, [`docs/OSS_STRATEGY.md`](docs/OSS_STRATEGY.md) for licensing, brand, governance, DevOps, and sustainability decisions, and [`docs/guides/remote-pi-thin-stream.md`](docs/guides/remote-pi-thin-stream.md) for running headless remote Raspberry Pi nodes over Thin-Stream.

## Hardware

| Device | State | Notes |
| :--- | :--- | :--- |
| Simulator | **Works** | Default when `--device` is omitted |
| RTL-SDR Blog V4 via `rtl_tcp` | **Works** for spectrum, scan, record, ADS-B | [HIL report](docs/qa/BAZZITE_HIL_QA_REPORT.md) |
| RTL-SDR native USB (`hw-rtlsdr-c`) | **Not yet** | No feature or device URI in `cq-sentinel` (A11) |
| `sigmf://` replay | **Partial** | Local tests only |
| PlutoSDR, SpyServer | **Partial** | Mock-server tests only, no physical hardware |
| HackRF, Airspy, SoapySDR devices | **Not yet** | Scaffolding in `cq-hw`; not reachable from `cq-sentinel` |

Details: [`docs/guides/hardware-matrix.md`](docs/guides/hardware-matrix.md).

## Building (Phase 0 Bootstrap)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p cq-sentinel -- doctor --json
```

## Upstream Acknowledgements

CQ stands on the shoulders of open-source radio pioneers: **Alexandre Rouma (`SDR++`)**, **Aang23 & contributors (`SatDump`)**, **Joe Taylor K1JT & team (`WSJT-X`)**, **John Langner WB2OSZ (`Dire Wolf`)**, **Osmocom (`rtl-sdr`)**, and **RTL-SDR Blog (`rtl-sdr-blog`)**.

## License & Trademarks

- Core engine, DSP, hardware layer, decoders, CLI, and CQ Studio: **`AGPL-3.0-or-later`** ([`LICENSE`](LICENSE)).
- `cq-protocol`: **`MIT OR Apache-2.0`** ([`crates/cq-protocol/LICENSE-MIT`](crates/cq-protocol/LICENSE-MIT), [`crates/cq-protocol/LICENSE-APACHE`](crates/cq-protocol/LICENSE-APACHE)).
- Names, icons, logos, and official `cqradio.dev` release channels are protected by [`TRADEMARK.md`](TRADEMARK.md).

73 de **EA4JGC** (`pescrv`).
