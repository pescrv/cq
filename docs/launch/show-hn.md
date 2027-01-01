# Launch Draft: Show HN

> **Target window:** Tuesday, Jan 12, 2027 (or Tue Jan 5) at **14:30 CET / 08:30 EST**
> **Submit URL:** `https://github.com/pescrv/cq` *(alternative: `https://cqradio.app`, though GitHub typically earns stronger technical engagement on Show HN)*
> **Rule:** Post the author comment below within 60 seconds of submitting.

---

## Submission Title (choose one; <= 80 chars)

**Option A (Recommended — crisp & systems-focused):**
`Show HN: CQ – Single-binary Rust SDR receiver, web UI, and RX-only MCP server`

**Option B (Minimalist):**
`Show HN: CQ – Receive-only SDR workstation and headless daemon in Rust`

---

## Immediate Author Comment (post right after submitting)

Hi HN! I'm Pablo (`EA4JGC`), and I built **CQ** (`v0.1.0-alpha.1`) because running an unattended RTL-SDR receive station on Linux/Raspberry Pi meant duct-taping `rtl_sdr`, `rtl_tcp`, `ffmpeg`, `satdump`, `direwolf`, and Python cron scripts together — and having the whole chain die silently on a USB hiccup.

CQ replaces that glue with one native Rust binary (`cq-sentinel`, ~3 MB compressed) plus an optional web workstation (`CQ Studio`, demoable without hardware via `--device sim`).

Website, docs & 4-minute walkthrough: https://cqradio.app (47 s trailer: https://cqradio.app/assets/video/cq-trailer.mp4)
Release binaries (Linux `.deb`/`.rpm`/`.tar.gz`, macOS arm64, Windows x64): https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

### Engineering highlights
- **Zero-alloc DSP hot path:** 64B-aligned `IqBlock` pool + `rtrb` SPSC ring buffers, verified at 0 heap allocations in `crates/cq-dsp/tests/zero_alloc.rs`. During a 4.5-hour continuous soak at 2.048 MSPS on an RTL-SDR Blog V4, `cq-sentinel serve` held 8.5–9.0 MB RSS with 0 dropped blocks.
- **Single-owner `DeviceArbiter`:** `serve` owns the dongle and multiplexes multi-VFO slices, the web UI (`CQ Studio`, 80–300 KB/s Thin-Stream WebSocket), CLI clients, and the RX-only MCP server without exclusive USB lock fights.
- **Physical USB recovery:** Tested by physically unplugging and replugging an RTL-SDR Blog V4 on Linux (`rtlsdr://0`, USB Dev 022 → 023): the same `serve` PID stayed active with 0 dropped blocks and resumed live ADS-B decoding immediately.
- **Honest measurements:** `dBFS` + `SNR dB` only (no invented S-units), explicit `SIMULATED` badges when running `--device sim`, and coverage tracking so unmonitored bands are never reported as "quiet."
- **RX-only MCP (`rigctld` lineage):** Completely optional (`cq-sentinel mcp` attaches as a client to `serve` via stdio or token-authenticated `--http`). Designed so scripts or assistants can ask a headless station *"what was decoded in the last hour?"* without touching hardware directly or ever transmitting.

### What is actually verified vs. not yet (alpha honesty)
I've separated every feature into three explicit evidence tiers in the README and `docs/RF_VERIFICATION.md`:
- **Verified on real RF / hardware:** ADS-B (1090 MHz, 406 live messages in `serve` / 120 frames in 5 s HIL), 4.5 h soak (0 drops), physical USB hot-unplug/replug, NFM/CTCSS/SigMF v1.0.0 (`0.000%` clipping), Meteor-M2 LRPT 72k (3,860 RS-valid CADUs on a full 15 min capture; >99.9% pixel match vs SatDump on a 120 s slice with 221 composite + curvature correction + TLE coastlines), and `serve` + `mcp` e2e on a real dongle.
- **Verified on real captures / independent oracles:** FT8 against WSJT-X `ft8sim` (50/50 at -15/-18 dB, 46/50 at -20 dB, 0 false positives), LoRa SF7–12 against EPFL `gr-lora_sdr` (96/96 symbol match) + CC0 RN2483 & off-air Meshtastic captures, APRS against Dire Wolf `gen_packets` (65/100 rising noise vs Dire Wolf's 72).
- **Synthetic / not yet hardware-tested:** FT4, CW, VOR, NOAA APT (replay only); HackRF, Airspy, PlutoSDR, SpyServer, SoapySDR drivers are scaffolding only right now. macOS/Windows prebuilt binaries are unsigned for alpha.1 (SignPath OSS signing for Windows is next now that the repo is public).

### Licensing
Core (`cq-dsp`, `cq-hw`, `cq-decoders`, `cq-engine`, `cq-sentinel`, `CQ Studio`) is `AGPL-3.0-or-later`; `cq-protocol` (wire frames + MCP schemas) is `MIT OR Apache-2.0`. Standing on the shoulders of `SDR++`, `SatDump`, `WSJT-X`, `Dire Wolf`, `Osmocom`, `RTL-SDR Blog`, and `bastibl/rtlsdr-nusb`.

Happy to answer anything about the DSP pipeline, clean-room decoders, USB recovery, or how we verify against reference tools!
