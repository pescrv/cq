# Launch Draft: `r/amateurradio`

> **Target window:** Saturday, Jan 16, 2027 (or Sat Jan 9) at **15:30 CET / 09:30 EST** (peak weekend shack-tinkering window)
> **Tone:** Ham-to-ham, zero AI buzzwords, practical shack focus, signed with callsign & locator.
> **Media:** Attach `/mnt/data/cq/launch/clips/cq-1-repetidores-en.mp4` (24 s) or `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (47 s), or a real shack / RTL-SDR Blog V4 desk photo. Full 4m 43s walkthrough: `https://cqradio.app/assets/video/cq-howto-en.mp4`.

---

**Title:** `CQ (v0.1.0-alpha.1): Open-source single-binary Rust SDR receiver & web UI for headless Linux/Pi receive stations`

**Body:**

Hi all,

I'm Pablo, **EA4JGC** (`IM99UF`). I've been building **CQ** (`AGPL-3.0-or-later`), an open-source, receive-only SDR engine (`cq-sentinel`) and web workstation (`CQ Studio`) in Rust so I could run a quiet, unattended RTL-SDR receive station on Linux/Raspberry Pi without babysitting five separate daemons and Python scripts.

It just went public as **`v0.1.0-alpha.1`**:
- **Website:** https://cqradio.app
- **Source & releases (`.deb`/`.rpm`/Linux/macOS arm64/Windows x64):** https://github.com/pescrv/cq

### Why I built it
- **One ~3 MB native binary, zero accounts, zero cloud, zero telemetry.** Runs completely offline.
- **Multi-VFO + Thin-Stream UI:** Keep the dongle attached to a Pi or mini-PC near the antenna, and tune from a laptop or phone over LAN/Tailscale (80–300 KB/s). Includes **Full**, **Simple**, and touch-first **Field** modes.
- **Survives USB glitches:** Physically unplugged and replugged an RTL-SDR Blog V4 during testing — `cq-sentinel serve` stayed up on the same PID with **0 dropped blocks** and resumed decoding. Also ran a 4.5-hour continuous soak at 2.048 MSPS with 0 drops and ~9 MB RAM.
- **Honest RF units:** `dBFS` + `SNR dB` only (no invented S-units), plus built-in SigMF v1.0.0 IQ recording (`core:hw` and `core:datetime` populated automatically).

### Honest status of decoders & hardware (public alpha)
- **Tested on real RF / hardware:** RTL-SDR (`rtlsdr://` native USB & `rtl_tcp://`), NFM + CTCSS (verified on local 70cm repeater `438.650 MHz`, 0% WAV clipping), ADS-B live off-air, Meteor-M2 LRPT 72k (3,860 RS-valid CADUs on a full 15-min capture, >99.9% pixel match vs SatDump on a 120 s slice with 221 composite, curvature correction, and `--tle` coastlines).
- **Tested on independent oracles / real captures:** FT8 vs WSJT-X `ft8sim` (50/50 at -15/-18 dB, 46/50 at -20 dB, 0 false positives), APRS vs Dire Wolf `gen_packets` (65/100 rising noise vs Dire Wolf's 72), LoRa SF7–12 (EPFL `gr-lora_sdr` 96/96 match + off-air Meshtastic SF11/250 kHz).
- **Not yet hardware-verified:** FT4, CW, VOR, NOAA APT (synthetic/replay only); Airspy, HackRF, PlutoSDR, and SoapySDR are still scaffolding.

### Non-coder contributions welcome!
Bandplans (IARU Region 1 Spain/EU, US, Japan) live as plain TOML files in `bandplans/`. If you spot a regional error, want to contribute your local bandplan, or want to share a `cq-sentinel doctor --json` hardware report, there's a zero-Git issue template specifically for hams.

Standing on the shoulders of **WSJT-X** (K1JT & team), **Dire Wolf** (WB2OSZ), **SDR++**, **SatDump**, **Osmocom**, **RTL-SDR Blog**, **readsb**, and **Hamlib**.

73 de **EA4JGC** (`IM99UF`)
