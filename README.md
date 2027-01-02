<p align="center">
  <img src="website/assets/cq-mark.svg" alt="CQ logo" width="64" height="64">
</p>

<h1 align="center">CQ</h1>

<p align="center">
  <strong>Receive-only SDR workstation, CLI, and native MCP server in Rust.</strong><br>
  One native binary (<code>cq-sentinel</code>) + modern web/desktop UI (<code>CQ Studio</code>) with zero accounts, zero telemetry, and zero Python/ffmpeg glue.
</p>

<p align="center">
  <a href="https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.2"><strong>Download v0.1.0-alpha.2</strong></a> ·
  <a href="#get-started">Get Started</a> ·
  <a href="#verification-status">Verification Status</a> ·
  <a href="https://cqradio.app">Website</a> ·
  <a href="ROADMAP.md">Roadmap</a> ·
  <a href="https://github.com/sponsors/pescrv">Sponsor</a>
</p>

<p align="center">
  <a href="https://cqradio.app/#trailer"><img src="website/assets/video/cq-trailer.jpg" alt="Watch the CQ trailer (47 s)" width="720"></a>
  <br>
  <sub><a href="https://cqradio.app/#trailer">Watch the trailer (47 s)</a> · <a href="https://cqradio.app/#howto">How to set it up (4:44)</a> · <a href="https://cqradio.app/es/#howto">Cómo montarlo</a></sub>
</p>

<p align="center">
  <img src="website/assets/shots/full-default-1x.webp" alt="CQ Studio Full Radio mode with 2.048 MHz spectrum, waterfall, 3x Fs panoramic minimap, Inspector Dock, and SIMULATED badge" width="960">
  <br>
  <sub>CQ Studio <strong>Full</strong> mode (simulator capture, <code>--device sim</code>): grab-and-drag panning, cursor-anchored wheel zoom, and 3× Fs panoramic minimap.</sub>
</p>

---

## Why CQ?

Traditional SDR setups glue together `rtl_sdr`, `ffmpeg`, `satdump`, Python scripts, and headless OpenGL plugins. **CQ** replaces that stack with:

- **One native Rust binary (`cq-sentinel`)**: `doctor`, `spectrum`, `tune`, `scan`, `weak`, `decode`, `sat`, `record`, `watch`, `mcp`, and `serve` (`AGPL-3.0-or-later`).
- **Three UI complexity levels (`CQ Studio`)**:
  - **Full** — Workstation with digit-scrubbable VFO, bandplans, **3× Fs panoramic minimap**, multi-VFO slices, Inspector Dock, Decoders rail, unified Map + 48 h Meteor passes, History coverage, and `Ctrl/Cmd+K` palette.
  - **Simple** — Clean desktop layout with explicit tuner-ownership lock strip (`ADS-B`, `AIS`, `APRS`, `Meteor LRPT`).
  - **Field** — Touch-first layout for phone (`390×844`) and handhelds (ROG Ally `1280×720`) with **Gamepad HUD** (XInput).
- **Safe RX-only automation**: Native `cq-sentinel mcp` server (stdio and token-authenticated `--http`) attaches directly to the running `serve` daemon so AI assistants and scripts can query spectrum, history, and decoders without touching the hardware directly.
- **Built for real hardware**: Native USB RTL-SDR (`rtlsdr://`) plus `rtl_tcp://`, verified with **real physical USB hot-unplug/replug recovery** (0 dropped blocks) and a 4.5-hour soak.
- **Honest measurements only**: `dBFS` + `SNR dB` (no invented S-units), explicit `SIMULATED` badges, and clear coverage tracking so unmonitored bands are never reported as "quiet."

<table>
  <tr>
    <td width="50%"><img src="website/assets/shots/full-zoomed-in.webp" alt="4.8x cursor-anchored zoom with minimap lens" width="100%"><br><sub>4.8× cursor-anchored wheel zoom &amp; resizable minimap lens</sub></td>
    <td width="50%"><img src="website/assets/shots/field-tune-pad.webp" alt="CQ Studio Field mode with Gamepad HUD" width="100%"><br><sub><strong>Field</strong> mode (1280×720) with Xbox / ROG Ally Gamepad HUD</sub></td>
  </tr>
</table>

---

## Get Started

### 1. Install `cq-sentinel`

**Option A — Prebuilt release (`v0.1.0-alpha.2`):**

Download the archive or package for your platform from [GitHub Releases](https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.2) and verify with `SHA256SUMS`. The Linux builds are statically linked, so they do not depend on the distribution's glibc version:

```bash
# Debian / Ubuntu / Raspberry Pi OS (amd64, arm64, or armhf)
sudo dpkg -i cq-sentinel_0.1.0-alpha.2_amd64.deb   # or _arm64.deb, or _armhf.deb (32-bit Raspberry Pi OS)

# Fedora / RHEL / Bazzite
sudo rpm -Uvh cq-sentinel-0.1.0-alpha.2.amd64.rpm
```

**Option B — Build from source (Rust stable):**

```bash
git clone https://github.com/pescrv/cq.git
cd cq
cargo build --release -p cq-sentinel
./target/release/cq-sentinel doctor
```

> **macOS note:** Prebuilt macOS archives are unsigned for `v0.1.0-alpha.2` (run `xattr -d com.apple.quarantine ./cq-sentinel` if Gatekeeper blocks first launch).

### 2. Run your first receiver (real dongle or simulator)

With an RTL-SDR plugged in, `--device` is optional (`CQ_AUTODETECT=0` disables auto-detection). No dongle handy? Pass `--device sim`:

```bash
# Check USB, udev rules, and drivers
cq-sentinel doctor

# List all decoders and their real-world verification tier
cq-sentinel decode --list

# Tune and decode aircraft (SI suffixes like 1090M, 144.8M, 12.5k work everywhere)
cq-sentinel decode --decoder adsb --freq 1090M --duration-ms 10000

# Record IQ to SigMF v1.0.0 (writes core:datetime and core:hw automatically)
cq-sentinel record --freq 144.8M --duration 10 --output capture

# Start the live WebSocket backend for CQ Studio and MCP
cq-sentinel serve --port 5259 --freq 145.5M
# Or try without hardware:
cq-sentinel serve --port 5259 --device sim --freq 145.5M
```

> **RTL-SDR Blog V4 tip:** Native `rtlsdr://` (`vendor/rtlsdr-nusb`) works plug-and-play for VHF/ADS-B and survives physical USB unplug/replug. If UHF gain reads lower than expected on your antenna, use `--device rtl_tcp://127.0.0.1:1234` with the `rtl-sdr-blog` driver.

### 3. Open CQ Studio (Web / Dev)

```bash
cd apps/cq-studio
npm ci
npm run dev
# Open http://localhost:1420/?ws=ws://127.0.0.1:5259&ui=full
# Switch modes anytime with ?ui=full | ?ui=simple | ?ui=field
```

### 4. Connect MCP (RX-only)

With `cq-sentinel serve` running, `cq-sentinel mcp` attaches cleanly as a client (zero exclusive hardware conflicts):

```bash
# stdio transport (Claude Desktop / MCP clients)
cq-sentinel mcp

# Authenticated HTTP transport (CQ_MCP_TOKEN required)
CQ_MCP_TOKEN="$(openssl rand -hex 32)" cq-sentinel mcp --http 127.0.0.1:5261
```

Details: [MCP safety & tools](docs/guides/mcp-safety.md) · [Remote Pi Thin-Stream](docs/guides/remote-pi-thin-stream.md).

---

## Verification Status

CQ is in **public alpha (`v0.1.0-alpha.2`)**. Every capability is labeled by how it has actually been tested — full details in [RF verification](docs/RF_VERIFICATION.md) and [hardware matrix](docs/guides/hardware-matrix.md).

### Verified on Real RF / Hardware

| Capability | Evidence |
| :--- | :--- |
| **ADS-B** (1090 MHz) | Live off-air on RTL-SDR: 120 frames in 5 s (HIL report), 406 messages in `serve`, 45 frames in 3 s immediately after USB replug |
| **Meteor-M2 LRPT** (72k) | Full 15 min pass: 3,860 RS-valid CADUs; 120 s slice matches SatDump >99.9% pixels within 2 grey levels (221 composite, curvature correction, `--tle` coastlines) |
| **USB hot-unplug / replug** | Physical unplug & replug on Bazzite (`rtlsdr://0`, `Dev 022 → 023`): same `serve` PID stayed `active`, **0** dropped blocks, live ADS-B resumed |
| **4.5 h soak** | Continuous `2.048 MSPS` on RTL-SDR Blog V4 via `rtl_tcp`, **0** dropped blocks, no audio gap >200 ms |
| **NFM / CTCSS / SigMF** | Real RF on `438.650 MHz`: **0.000% WAV clipping** (soft limiter), `ctcssHz: null` on voice/noise, `core:hw` & `core:datetime` populated |
| **`serve` + `mcp` e2e** | Verified end-to-end on real RTL-SDR (`rf_status_and_hardware`, `rf_decode adsb`) |
| **ACARS** | Decoded live on air overnight Dec 30–31, 2026 (`AA0068`, Miami→Madrid); Pi 3B streaming IQ via `rtl_tcp` to `cq-sentinel` on a NAS |
| **DMR** | Decoded live on air overnight Dec 30–31, 2026 (2 DMR frames); Pi 3B streaming IQ via `rtl_tcp` to `cq-sentinel` on a NAS |
| **Raspberry Pi 3B field runs** | Two roles (Dec 30, 2026 – Jan 1, 2027): (1) Pi 3B as `rtl_tcp` IQ source → `cq-sentinel` on a NAS (13,804 ADS-B msgs / 118 aircraft, ACARS `AA0068` Miami→Madrid, 2 DMR frames; HF <24 MHz failed, wrapper script restarted, undervoltage warnings); (2) local 32-bit `armv7l` (`armhf`) `cq-sentinel 0.0.1` build running an FM repeater sweep on the Pi itself (captured `EA4CZR-R` and `ED4YAJ` on Jan 1). On Jan 2, 2027 the published `v0.1.0-alpha.2` `armhf` binary was also run on the Pi 3B, without a dongle: `--version`, the simulator, and an ADS-B recording, decoded correctly but **slower than real time** (4 s of IQ took 16 s, with the station's other services running). **The `arm64` release binary is not yet tested on a Raspberry Pi.** |

### Verified on Real Captures / Independent Oracles

| Decoder | Evidence |
| :--- | :--- |
| **FT8** | WSJT-X `ft8sim`: **50/50** at −15 / −18 dB, **46/50** at −20 dB, 0 false positives |
| **LoRa** (SF7–12) | EPFL `gr-lora_sdr` 96/96 symbol match; CC0 RN2483 capture (5/5 CRC) + off-air Meshtastic SF11/250 kHz |
| **APRS** | Dire Wolf `gen_packets`: 4/4 clean, **65/100** on `-n 100` rising noise (Dire Wolf gets 72); nominal-freq fix in `serve` |
| **AIS**, **POCSAG** | Verified on public/local captures ([results](docs/qa/REAL_RECORDINGS.md)); on-air confirmation pending |

### Synthetic / Self-Consistency Only

- **FT4**, **CW**, **VOR**, **NOAA APT** (retired satellites; replay only) — tested against generated I/Q.
- **Hardware scaffolding** (not yet verified on real devices): `pluto://`, `spyserver://`, HackRF, Airspy, SoapySDR.

---

## CLI Quick Reference

```bash
cq-sentinel spectrum --freq 100M --json
cq-sentinel scan --start 144M --end 146M --json
cq-sentinel tune --freq 145.775M --mode nfm --duration 10 --output out.wav
cq-sentinel weak --freq 145.025M --span 5k --max-drift 1.0 --duration 60
cq-sentinel sat --tle current.txt --lat 40.42 --lon -3.70 --hours 24
cq-sentinel watch --config /etc/cq/sentinel.toml
```

Check `cq-sentinel decode --list` for the exact verification label of every decoder (`real-rf`, `capture`, `synthetic`, `retired-sat`).

## Station location (QTH)

The location is configured on `serve`; CQ Studio shows it and uses it for the map, distances, bearings, range rings and satellite passes. There is no default. The coordinates below are examples.

```bash
cq-sentinel serve --lat 40.0 --lon -3.0
cq-sentinel serve --locator IN80                  # 4 or 6 character Maidenhead locator
cq-sentinel serve --config /etc/cq/sentinel.toml
```

In the config file (the TOML or JSON one of `watch --config`) set `latitude` and `longitude`, or `locator`:

```toml
latitude = 40.0
longitude = -3.0
```

- `serve` reads only the location from the file; `watch` ignores it. Unknown keys are rejected.
- The command line wins over the file. Latitude and longitude go together, and not with a locator.
- The desktop app passes its own `sentinel.toml` to the engine it starts, if the file exists: `~/Library/Application Support/dev.cqradio.studio/sentinel.toml` (macOS), `~/.config/dev.cqradio.studio/sentinel.toml` (Linux, or under `$XDG_CONFIG_HOME`), `%APPDATA%\dev.cqradio.studio\sentinel.toml` (Windows). Quit and reopen the app after editing it. An app that attaches to an already running `serve` uses that server's location.
- Every client that can connect to `serve` receives the location. Use a 4 character locator or fewer decimals to share less.

---

## Architecture

```text
  CLI / Scripts      MCP (RX-only)      watch (SGP4)        CQ Studio (Web / Tauri v2)
        \                 |                  |                         /
         +----------------+------------------+------------------------+
                          |  in-process or WebSocket (Thin-Stream 80–300 KB/s)
                    [cq-protocol]  (MIT OR Apache-2.0)
                          |
                    [cq-engine]    DeviceArbiter (leases, multi-VFO, AudioChain)
                   /      |      \
            [cq-dsp]   [cq-hw]   [cq-decoders]
```

**Docs:** [Architecture](docs/ARCHITECTURE.md) · [CPU Cost](docs/guides/cpu-cost.md) · [Benchmarks](benchmarks/README.md) · [Roadmap](ROADMAP.md)

## Development

```bash
# Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# CQ Studio
cd apps/cq-studio && npm test && npm run build
```

## Upstream Acknowledgements

CQ builds on open-source radio pioneers: **Alexandre Rouma (`SDR++`)**, **Aang23 & contributors (`SatDump`)**, **Joe Taylor K1JT & team (`WSJT-X`)**, **John Langner WB2OSZ (`Dire Wolf`)**, **Osmocom (`rtl-sdr`)**, **RTL-SDR Blog (`rtl-sdr-blog`)**, and **bastibl (`rtlsdr-nusb`)**.

## License & Trademarks

- Core engine, DSP, hardware layer, decoders, CLI, and CQ Studio: **`AGPL-3.0-or-later`** ([`LICENSE`](LICENSE)).
- `cq-protocol`: **`MIT OR Apache-2.0`** ([`LICENSE-MIT`](crates/cq-protocol/LICENSE-MIT), [`LICENSE-APACHE`](crates/cq-protocol/LICENSE-APACHE)).
- Names, icons, logos, and official `cqradio.app` release channels are protected by [`TRADEMARK.md`](TRADEMARK.md).

73 de **EA4JGC** (`pescrv`).

## Sponsoring

Core CQ stays **free and AGPL**. If CQ saves you a weekend of glue scripts, consider [**GitHub Sponsors**](https://github.com/sponsors/pescrv) — hardware for real RF testing, macOS notarization, and maintenance time.
