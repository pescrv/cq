# Launch Drafts: `r/RTLSDR` & `r/SDR`

> **Target window:**
> - **`r/RTLSDR`**: Thursday, Jan 14, 2027 (or Thu Jan 7) at **15:30 CET / 09:30 EST**
> - **`r/SDR`**: Saturday, Jan 16, 2027 (or Sat Jan 9) at **15:00 CET / 09:00 EST** (different angle/framing, not a blind copy-paste)
> **Media to attach (ready to upload):**
> - **`r/RTLSDR`:** Upload `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (47 s, 14 MB) natively as Reddit video, OR `/mnt/data/cq/launch/clips/cq-2-aviones-en.mp4` (21 s, real Dublin ADS-B recording). Link the full 4m 43s walkthrough (`https://cqradio.app/assets/video/cq-howto-en.mp4`) in the post body!
> - **`r/SDR`:** Upload `/mnt/data/cq/launch/clips/cq-3-meteor-en.mp4` (25.5 s, 3.3 MB) or `/mnt/data/cq/artifacts/social/meteor-n2-4-formandose-en.gif` (4.6 MB).

---

## Post 1: `r/RTLSDR`

**Title:** `I built CQ: an open-source single-binary Rust SDR engine + web UI for RTL-SDR (0-drop 4.5h soak, USB replug recovery, ADS-B / Meteor LRPT / FT8 / LoRa)`

**Body:**

Hey everyone,

I got tired of gluing together `rtl_tcp`, `sdrpp`, `ffmpeg`, `satdump`, `direwolf`, and Python cron scripts just to keep a headless RTL-SDR Blog V4 running reliably on Linux/Raspberry Pi — especially when a single USB glitch silently killed the pipeline.

So I built **CQ** (`v0.1.0-alpha.1`), now public under `AGPL-3.0-or-later` (`cq-protocol` is `MIT OR Apache-2.0`):

- **Repo:** https://github.com/pescrv/cq
- **Website & docs:** https://cqradio.app
- **Downloads (`.deb`, `.rpm`, Linux/macOS arm64/Windows x64 + `SHA256SUMS`):** https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

- **47 s trailer & 4m 43s walkthrough:** https://cqradio.app/assets/video/cq-trailer.mp4 · https://cqradio.app/assets/video/cq-howto-en.mp4

### What's inside
- **One native Rust binary (`cq-sentinel`, ~3 MB compressed):** `doctor`, `spectrum`, `scan`, `tune`, `weak`, `decode`, `sat`, `record` (SigMF v1.0.0), `watch`, `serve`, and optional RX-only `mcp`. Zero Python/ffmpeg/OpenGL dependencies.
- **Native USB (`rtlsdr://`) + `rtl_tcp://`:** Tested physical unplug & replug on Linux with a Blog V4 — the same `serve` process stayed alive with **0 dropped blocks** and resumed live ADS-B decoding immediately.
- **CQ Studio (web UI):** Three layouts — **Full** (digit-scrubbable VFO, 3× Fs panoramic minimap, multi-VFO slices, Inspector Dock, Map + 48h Meteor passes), **Simple** (one-click lock strip), and **Field** (touch-first for phone & handhelds/ROG Ally with Gamepad HUD). You can try it without a dongle using `--device sim`.
- **Honest units only:** `dBFS` + `SNR dB` (no made-up S-units), explicit `SIMULATED` badge in sim mode.

### Honest verification status (`v0.1.0-alpha.1`)
Because SDR projects often over-promise, every decoder is tagged in `cq-sentinel decode --list` by how it was actually tested:

- **Real RF / hardware verified:**
  - **ADS-B (1090 MHz):** Live off-air on RTL-SDR (120 frames in 5 s HIL, 406 msgs in `serve`, 45 frames in 3 s right after USB replug).
  - **4.5 h soak @ 2.048 MSPS** on RTL-SDR Blog V4 (`rtl_tcp`): **0 dropped blocks**, 8.5–9.0 MB RSS, worst audio gap 85 ms.
  - **Meteor-M2 LRPT (72k):** Full 15-min real capture → 3,860 RS-valid CADUs; 120 s slice matches SatDump >99.9% pixels within 2 grey levels (221 composite, curvature correction, `--tle` coastlines). Live pass capture still pending.
  - **NFM / CTCSS / SigMF:** Real RF on 438.650 MHz, 0.000% WAV clipping.
- **Real captures / independent oracle verified:**
  - **FT8** (WSJT-X `ft8sim`): 50/50 at -15/-18 dB, 46/50 at -20 dB, 0 false positives.
  - **LoRa** (SF7–12): EPFL `gr-lora_sdr` 96/96 symbol match + CC0 RN2483 & off-air Meshtastic SF11/250 kHz.
  - **APRS** (Dire Wolf `gen_packets`): 4/4 clean, 65/100 on rising noise (Dire Wolf gets 72).
- **Still synthetic / not yet hardware-verified:** FT4, CW, VOR, NOAA APT (replay only); HackRF / Airspy / PlutoSDR / SoapySDR are scaffolding only. macOS & Windows builds are unsigned in alpha.1.

### Quick try (Linux / Pi)
```bash
cq-sentinel doctor
cq-sentinel decode --decoder adsb --freq 1090M --duration-ms 10000
cq-sentinel serve --port 5259 --freq 145.5M   # add --device sim if no dongle plugged in
```

*Blog V4 tip:* Native `rtlsdr://` works plug-and-play for VHF/ADS-B and survives hot-unplug; if UHF gain feels low on your antenna, `--device rtl_tcp://127.0.0.1:1234` with `rtl-sdr-blog` works too.

Huge thanks to the giants this stands on: **SDR++**, **SatDump**, **WSJT-X**, **Dire Wolf**, **Osmocom rtl-sdr**, **RTL-SDR Blog**, **bastibl (`rtlsdr-nusb`)**, and **readsb**.

Would love real-world feedback — especially `cq-sentinel doctor --json` reports on different RTL-SDR dongles and Raspberry Pis!

73 de **EA4JGC**

---

## Post 2: `r/SDR` (Adapted angle — Architecture & Multi-Client Thin-Stream)

**Title:** `CQ (v0.1.0-alpha.1): single-binary Rust SDR daemon + Thin-Stream web workstation with 0-alloc DSP and honest verification tiers`

**Body:**

Hi r/SDR,

I just opened up **CQ** (`https://github.com/pescrv/cq` · `https://cqradio.app`), a receive-only SDR engine (`cq-sentinel`) and web UI (`CQ Studio`) written from scratch in Rust (`AGPL-3.0-or-later`; `cq-protocol` is `MIT OR Apache-2.0`).

The design goal was a **single-owner headless receiver** that can sit on a Linux box or Raspberry Pi and serve multiple clients cleanly over LAN/Tailscale without OpenGL/X11 dependencies or exclusive USB lock fights:

- **Thin-Stream WebSocket (80–300 KB/s):** Stream spectrum, waterfall, audio, decoded frames, and satellite imagery to desktop, phone (`Field` mode), or handheld (`ROG Ally` Gamepad HUD) without saturating Wi-Fi.
- **Zero-alloc DSP hot path:** Verified in CI (`0` heap allocations per IQ block across NCO, FFT, half-band cascade, demod, Farrow resampler, and DNR); 4.5-hour soak at 2.048 MSPS held ~9 MB RSS with 0 dropped blocks.
- **Real USB hot-unplug/replug recovery:** Unplugging and replugging an RTL-SDR on Linux keeps the `serve` daemon alive with 0 drops and resumes decoding automatically.
- **Explicit 3-tier verification:** Every decoder (`cq-sentinel decode --list`) is labeled `real-rf`, `capture`, `synthetic`, or `retired-sat` so it's always obvious what has actually been proven on real RF vs. synthetic IQ.

Right now **RTL-SDR** (`rtlsdr://` native USB + `rtl_tcp://`) is the only hardware-verified tier; PlutoSDR, HackRF, Airspy, SpyServer, and SoapySDR are scaffolding and explicitly marked untested. Prebuilt `.deb`, `.rpm`, and Linux/macOS arm64/Windows x64 archives are up in `v0.1.0-alpha.1` (or test without hardware using `--device sim`).

Feedback, bandplan corrections (plain TOML in `bandplans/`), and `doctor --json` hardware reports are very welcome.

Thanks to **SDR++**, **SatDump**, **WSJT-X**, **Dire Wolf**, **Osmocom**, **RTL-SDR Blog**, and **bastibl (`rtlsdr-nusb`)** for paving the road.

73 de EA4JGC
