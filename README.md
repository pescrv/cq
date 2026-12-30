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

State on 2026-12-30; on-air results are scoped in [RF verification](docs/RF_VERIFICATION.md). Codes (A1–A14) refer to the [audit](docs/qa/WAVE_1_31_AUDIT.md) of commit `89fced2`.

> CQ is in a **feature freeze** ahead of public launch: only real-RF / independently verified features are treated as headline capabilities. Everything else is kept clearly labeled below or deferred to [ROADMAP.md](ROADMAP.md) / GitHub Issues.

### Launched & tested

| Area | Evidence |
| :--- | :--- |
| `spectrum`, `scan` | Read samples from the selected device. `scan` covers the whole range or fails with a message |
| `record` | IQ streamed to SigMF (up to 3600 s per run; Ctrl-C / SIGTERM finalizes files, exit 130). `core:datetime` / `core:hw` metadata is implemented and tested (pending one live Blog V4 check) |
| `doctor` | Run on Bazzite ([HIL report](docs/qa/BAZZITE_HIL_QA_REPORT.md)); `--fix` is a dry run |
| `sat` | Predicts from now with your `--tle`; matches the reference `sgp4` library. Old elements are flagged or refused |
| **ADS-B** decoder | Works on air: 120 frames from a 5 s capture (HIL report); 406 messages received live through `serve` |
| **FT8** decoder | Independent `ft8sim` oracle: 50/50 at -15 and **-18 dB**, **46/50 at -20 dB**, no false messages. Free text and `CQ PJ4/K1ABC` are not decoded |
| **LoRa** decoder | Matches EPFL `gr-lora_sdr` symbols (SF7–12, all CRs, 96/96) and decodes real CC0 RN2483 (SX1276) capture (5/5 valid CRC) + three off-air SF11/250 kHz Meshtastic packets |
| **Meteor LRPT** (72k) | From 120 s of our own Meteor-M N2-4 recording: >99.9% of pixels SatDump also received match within 2 grey levels. Full 15 min pass gives 3,860 RS-valid CADUs (no whole-pass comparison published yet; no live pass yet). Saves 221 composite, curvature correction, and `--tle` coastlines |
| `serve` long-run capture | 4.5 h soak on RTL-SDR Blog V4 via `rtl_tcp` at 2.048 MSPS with 0 dropped blocks and no audio gap >200 ms |

### Launched, not yet fully verified

| Area | State | Evidence / Gaps |
| :--- | :--- | :--- |
| **APRS** decoder | Works on generated signals | Dire Wolf `gen_packets` oracle: 4/4 clean, **65/100** on `-n 100` rising noise (Dire Wolf gets 72). Known `serve` bug: inherits unrelated `Radio` VFO offset |
| **AIS**, **POCSAG** decoders | Partial / generated | Off-air recordings in [results](docs/qa/REAL_RECORDINGS.md) (AIS misses most frames; POCSAG reads all three rates from audio). ~27 min on-air runs heard no signal above threshold |
| **FT4**, **ACARS**, **CW**, **VOR**, **NOAA APT** | Partial / synthetic | Checked with our own generated I/Q; not scored against independent generators or real passes |
| **DMR** decoder | Partial | Own encoder + one off-air capture (talkgroup & ID read); no voice audio |
| `tune` | Generated signals | Bandwidth per mode, 48 kHz audio. Known NFM defects: WAV clipping on noise and CTCSS false-triggering |
| `decode` from I/Q or `--device` | Mock / offline | Live path tested with a fake `rtl_tcp`; `decode --device` not yet recorded on a physical dongle |
| `serve` waterfall, meters, decoders, replay | Partial | Waterfall/meters not recorded as checked on dongle; ADS-B works live in `serve`, other decoders on generated signals; Meteor `SIMG` strips tested via replay |
| `serve` dead-source recovery | Fake `rtl_tcp` | Reports dead source (5 s `rtl_tcp`, 2 s `rtlsdr://`) and reconnects with backoff; not tried with a real hung/unplugged dongle |
| `rigctl` server | Generated signals | `f`/`F`/`m` exercised (HIL report); `STRENGTH` is the measured level |
| `watch` | Generated signals | Runs decoders until SIGTERM / Ctrl-C (`--config` TOML/JSON); scheduled satellite passes not implemented |
| `mcp` & `mcp --http` | Simulator / local | Client of running `serve` with mandatory `CQ_MCP_TOKEN` for HTTP ([details](docs/guides/mcp-safety.md)). Not yet tried behind HTTPS proxy or from a real Claude app |
| History, pictures & `sentinel` | Simulator / fake `rtl_tcp` | Sweep and fixed-window watching with coverage history ([details](docs/guides/mcp-safety.md#two-levels-of-watching)); not tried on a dongle |
| `weak` | Generated signals | Linear drift-compensated spectrum averaging; not tried on a real capture |
| CQ Studio (web) | Simulator only | Every tab checked at desktop width and 390 px against `serve --device sim`; native Tauri desktop bundle pending |
| CPU cost | Server measured | No Raspberry Pi measurements yet; Pi figures are estimates ([details](docs/guides/cpu-cost.md)) |

### On the roadmap (post-launch)

| Area | Planned items |
| :--- | :--- |
| **Launch blockers** | Fix `aprs` VFO offset in `serve`, NFM WAV clipping, CTCSS 4-gate + unlatching; live Blog V4 check of SigMF `core:datetime`/`core:hw` ([ROADMAP.md](ROADMAP.md)) |
| **Distribution** | Signed macOS builds (`Developer ID`), Windows SignPath signing, APT repo on `cqradio.dev`, Homebrew/Scoop/Winget, nightly HIL CI |
| **New hardware** | HackRF, Airspy R2/Mini/HF+, HydraSDR, PlutoSDR (real hardware), SpyServer (real hardware), SoapySDR |
| **New decoders** | Radiosondes (`RS41`/`DFM`/`M10`), `VDL2`, `RDS`, `DAB+`, `TETRA`, digital voice (`D-STAR`/`YSF`/`M17`/`P25`/`NXDN`), `FLEX`, `WSPR`, `DSC`/`NAVTEX`, `wM-Bus` |
| **CQ Studio UX** | Native Tauri bundle, optional WebUSB RX mode |
| **CLI & audio** | `scan --band`, `sat predict`, `bench`, OGG/Opus output, Pi 3B+ decoder optimization, auto-ppm tracking |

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
