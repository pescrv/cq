# CQ

**Single-binary Rust SDR engine (`CQ Sentinel`) and cross-platform workstation (`CQ Studio`).**

CQ aims to replace fragile chains of `rtl_sdr` + `ffmpeg` + `satdump` + Python glue + headless OpenGL plugins with one native binary (`cq-sentinel`, target ~15 MB), designed for real radio hardware, deterministic CLI pipelines, autonomous monitoring, safe RX-only MCP automation, and **CQ Studio** (Tauri v2 desktop UI).

> Status: **private pre-release (`pescrv/cq`)**. The DSP and decoder libraries are largely real and most of the product layer now does the work or returns an error; several parts are still untested on physical hardware. See [Current status](#current-status).

## Family Overview

| Component | Name | Role | License |
| :--- | :--- | :--- | :--- |
| CLI / Daemon / MCP | **CQ Sentinel** (`cq-sentinel`) | Native binary for `doctor`, `spectrum`, `tune`, `scan`, `weak`, `decode`, `sat`, `record`, `watch`, `mcp`, `serve` | `AGPL-3.0-or-later` |
| Desktop UI | **CQ Studio** | Tauri v2 + React 19 workstation backed directly by `cq-sentinel serve` ([`apps/cq-studio/`](apps/cq-studio/README.md), web preview at [`cq-studio.pabloescriva.com`](https://cq-studio.pabloescriva.com/); native Tauri bundling pending) | `AGPL-3.0-or-later` |
| Wire & Schema Spec | `cq-protocol` | Binary frames (`SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG`), Bridge RPC, Thin-Stream, and MCP JSON schemas | `MIT OR Apache-2.0` |

## Current status

State on 2026-12-27; on-air results are from that day and the one before, scoped in [RF verification](docs/RF_VERIFICATION.md). Codes (A1–A14) refer to the [audit](docs/qa/WAVE_1_31_AUDIT.md) of commit `89fced2`.

| Area | State | Evidence |
| :--- | :--- | :--- |
| `spectrum`, `scan` | **Works** | Read samples from the selected device. `scan` covers the whole range or fails with a message |
| `weak` | **Works on generated signals** | Spectrum averaged along linear drift paths, with a false-alarm probability over all cells searched; measured rates are in the tests. Not tried on a real capture |
| `record` | **Works** | IQ streamed to SigMF, up to 3600 s per run; Ctrl-C / SIGTERM finalizes the files (exit 130). A 900 s run is tested on the simulator at a low rate, not on a dongle |
| `doctor` | **Works** | Run on Bazzite ([HIL report](docs/qa/BAZZITE_HIL_QA_REPORT.md)); `--fix` is a dry run |
| ADS-B decoder | **Works on air** | 120 frames from a 5 s capture (HIL report); 406 messages received live through `serve` |
| APRS, AIS, POCSAG decoders | **Works on generated signals** | Off-centre I/Q, checked with independent generators or readers; off-air recordings so far: see [results](docs/qa/REAL_RECORDINGS.md) (AIS misses most frames; POCSAG reads all three rates, from audio). On air, about 27 min each (and ACARS) heard no signal above the threshold and no messages, which says nothing about the decoders. POCSAG no longer pages on white noise |
| FT8 | **Works on generated signals** | `ft8sim` files to -20 dB, see below. Free text and `CQ PJ4/K1ABC` are not decoded |
| FT4 | **Partial** | I/Q and audio; not scored against an independent generator |
| ACARS, CW, VOR, NOAA APT | **Partial** | Checked with our own generated I/Q. APT no longer emits lines from white noise; no real pass decoded yet |
| DMR | **Partial** | Tested with our own encoder and one off-air capture, whose talkgroup and ID are read ([results](docs/qa/REAL_RECORDINGS.md)); no voice audio |
| LoRa | **Works on real captures (SF7/125 kHz, SF11/250 kHz)** | Matches EPFL `gr-lora_sdr` symbols (SF7–12, all CRs, 96/96) and decodes real CC0 Microchip RN2483 (SX1276) capture (5/5 valid CRC). Sync word `0x12` by default; `--sync-word` (`serve`: `syncWord`) selects `0x34`, another value or `any`. SF7/125 kHz by default; `--sf` and `--bw` (`serve`: `spreadingFactor`, `bandwidthHz`) select others, and SF11/250 kHz reads three off-air Meshtastic packets. Settings are not detected. Implicit headers, SF5/6, inverted IQ and 500 kHz untested off air |
| Meteor LRPT | **Works on a real pass (72k, one satellite)** | From 120 s of our own Meteor-M N2-4 recording to one picture per channel (`decode --image-dir`, `serve`): over 99.9% of the pixels that SatDump also received are within 2 grey levels, the rest are packets SatDump cut short. The pictures of the whole pass match within 1 when made from SatDump's frames. From I/Q, the full 15 min recording gives 3,860 RS-valid CADUs (orchestrator log); no whole-pass comparison with SatDump is published, and no picture has come from a live pass. 80k mode tested on synthetic IQ only. `decode --image-dir` also saves the 221 colour composite, corrected for Earth curvature, and with `--tle` coastlines and borders (about 2 pixels off on the one pass used to fit the imager's angles). No radiometric calibration |
| `decode` from I/Q or `--device` | **Works** | One front end tunes, filters and demodulates for each decoder; streams for the whole duration. Live path tested with a fake `rtl_tcp`; `decode --device` is not recorded as tested on the dongle |
| `tune` | **Works on generated signals** | Bandwidth per mode, 48 kHz audio |
| `serve` waterfall, meters, audio | **Works on generated signals** | One capture thread, 48 kHz audio of the selected VFO. On the dongle (via `rtl_tcp`, 2.048 MSPS): a 4.5 h soak with no dropped blocks and no audio gap over 200 ms. The waterfall and meters are not recorded as checked on the dongle; a retune shows up in about 60 ms with a mock `rtl_tcp` |
| `serve` decoders | **ADS-B works on air; the rest on generated signals** | Up to four on the live IQ, sent as `decoder.frame` events. A replayed off-air recording gives the same 83 ADS-B messages live and offline. Meteor pictures are sent as `SIMG` strips, tested by replaying a recording through a fake `rtl_tcp`, not yet on a live pass |
| `serve` recovery of a dead source | **Works with a fake `rtl_tcp`** | A source that stops delivering is reported (after 5 s of silence with `rtl_tcp`, 2 s with `rtlsdr://`), never shown as running, and reconnected with backoff; frequency, rate, gain and enabled decoders are restored, on every drop. Recordings in progress are closed, not resumed. Not tried with a real hung or unplugged dongle |
| `serve` recording, replay, SigMF, source select | **Works on generated signals** | Real WAV and SigMF files in the data directory, finalized on SIGTERM / Ctrl-C; anything unsupported returns an error |
| `rigctl` server | **Works on generated signals** | `f`/`F`/`m` exercised (HIL report); `STRENGTH` is the measured level |
| `watch` | **Works on generated signals** | Runs decoders on the received IQ until SIGTERM / Ctrl-C; TOML or JSON `--config`. Scheduled satellite passes are not implemented |
| `mcp` | **Partial** | A client of the running `serve`: status, tune and settings, activity switch, recordings, decode, survey, identify, listen, the recent history and the last picture, and sweep or window watching (`rf_sentinel`); an open Studio follows the changes. `--device` runs it standalone instead. Tested on the simulator only. VFO changes, satellite capture and loopback TX say "not implemented" ([details](docs/guides/mcp-safety.md)) |
| `mcp --http` | **Works locally** | The same tools over HTTP with a mandatory `CQ_MCP_TOKEN`, loopback by default. No TLS, not published anywhere, not tried behind a proxy or from a Claude app ([details](docs/guides/mcp-safety.md#mcp-over-http)) |
| History and pictures | **Works on the simulator and in tests** | `serve` keeps decoded messages, detected signals, monitored coverage and the last picture, for `rf_history`, `rf_picture` and Studio clients that connect later. Simulated entries are not written to disk. Messages and pictures in the history are covered by tests only ([details](docs/guides/mcp-safety.md#history)) |
| `sentinel` (sweep and fixed window) | **Works with a fake `rtl_tcp`** | Through the running `serve`: a sweep over a chosen range (short transmissions can be missed) or one window of about 2 MHz with every signal in it, both into the history, which says what was not looked at. CLI, RPC and MCP; Studio only shows that a sweep is running. Not tried on a dongle ([details](docs/guides/mcp-safety.md#two-levels-of-watching)) |
| `sat` | **Works** | Predicts from now with your `--tle`; matches the reference `sgp4` library. Old elements are flagged or refused |
| CQ Studio (web) | **Works on the simulator** | Every tab checked in a browser at desktop width and at 390 px against `serve --device sim`, which sends nothing the decoders can read. No desktop bundle yet |
| CPU cost | **Measured on one server; Pi figures are estimates** | Nothing was run on a Raspberry Pi. ADS-B is estimated to fit a Pi 4; no estimate for a Pi 3B+ ([details](docs/guides/cpu-cost.md)) |

Decoder test vectors in `cq-decoders` (`rf_verification`, the "golden oracle") come from our own encoders. They are **self-consistency tests**: they cannot catch a misunderstanding shared by encoder and decoder. Results against independent generators:

| Decoder | Independent generator | Result |
| :--- | :--- | :--- |
| APRS | Dire Wolf `gen_packets` | 4/4 as audio and as off-centre I/Q; **65/100** (audio) on the `-n 100` rising-noise file, where Dire Wolf gets 72 |
| AIS | Published messages, separate encoder | 3/3 on both channels, positions correct |
| ADS-B | Published frames as I/Q | 2/2 |
| FT8 | WSJT-X `ft8sim` (AWGN, 50 files each) | 50/50 at -15 and **-18 dB**; **46/50 at -20 dB**; no false messages. Details in [RF verification](docs/RF_VERIFICATION.md) |

## CLI

**Without `--device`, every command except `mcp` uses a plugged-in RTL-SDR dongle.** With none, `spectrum`, `scan`, `tune`, `record` and `decode` (without `--input`) use the built-in simulator, and their output says so (`"simulated": true`, or a `SIMULATED` / "simulator" notice); `serve` and `watch` stop with an error (`sim` must be asked for). `mcp` without `--device` never opens a receiver: it uses the running `serve`.

Device URIs:

- `rtl_tcp://127.0.0.1:1234`: RTL-SDR through a running `rtl_tcp`.
- `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]`: native USB in Rust ([`rtlsdr-nusb`](https://github.com/bastibl/rtlsdr-nusb)), in the default build, no `librtlsdr` or `libusb`. **A plugged-in dongle is used automatically when `--device` is omitted** (`CQ_AUTODETECT=0` turns that off). Linux needs the udev rules in `packaging/linux/`, Windows a WinUSB driver (Zadig). Build with `--features hw-rtlsdr-c` to use `librtlsdr` instead. **Tried on one dongle, an RTL-SDR Blog V4 Lite: with the upstream driver it opened and recorded but received no signal. With the patched copy in [`vendor/rtlsdr-nusb`](vendor/rtlsdr-nusb/CQ_CHANGES.md) it receives FM stations and strong UHF signals, at levels below `rtl_tcp` with the rtl-sdr-blog driver for the same gain (about 4 to 30 dB on UHF); HF reception is not checked.**
- `sim`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path` (`serve` plays a recording once; `--loop` repeats it). Public off-air recordings: `python3 scripts/fetch_fixtures.py` ([credits](fixtures/ATTRIBUTION.md)).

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
cq-sentinel watch --config /etc/cq/sentinel.toml   # example: crates/cq-sentinel/sentinel.example.toml
cq-sentinel watch --device sim --ticks 10 --json  # 10 s of simulated signal
cq-sentinel mcp # stdio (--http: authenticated HTTP); uses the running `serve`
cq-sentinel serve --port 5259 --device rtl_tcp://127.0.0.1:1234 --freq 100000000
```

`serve` accepts native clients, the desktop app and pages served from loopback. Other web origins need `--allow-origin`, and listening outside loopback needs a token in `CQ_SERVE_TOKEN`: see [Access control](docs/guides/remote-pi-thin-stream.md#access-control).

With `--device sim`, `serve` receives nothing at its default tuning: the simulator's NFM carrier is 12.5 kHz above the centre. The empty channel is muted by the NFM demodulator, so audio and WAV recordings are all zeros until the VFO is moved there (`vfo.setOffset` 12500; `rigctl F` retunes the centre and the carrier moves with it). The same muting can affect an empty NFM channel on a real receiver.

`serve` needs `curl` on the `PATH` at run time to fetch satellite orbital elements (preinstalled on macOS and Windows 10 or later; the `.deb` and `.rpm` packages depend on it). Without it, satellite passes report that error and everything else works.

Planned, not implemented: `scan --band`, `sat predict`, positional ranges or decoder names, `bench`, TLS for `mcp --http`, OGG/Opus output.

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
| Simulator | **Works** | `sim`; the default for one-shot commands only |
| RTL-SDR Blog V4 via `rtl_tcp` | **Works** for spectrum, scan, record, `serve`, ADS-B | [HIL report](docs/qa/BAZZITE_HIL_QA_REPORT.md) |
| RTL-SDR native USB (`rtlsdr://`) | **Receives on Blog V4 Lite** | Default build, detected automatically; tried only on that model, VHF and UHF. Lower UHF levels than `rtl_tcp`; HF not checked |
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
