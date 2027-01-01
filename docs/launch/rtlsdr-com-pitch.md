# Launch Draft: RTL-SDR.com Editorial Pitch

> **To:** `admin@rtl-sdr.com` (Carl Laufer / RTL-SDR.com editorial team)
> **Target window:** **Thursday, Jan 14, 2027** (or Thu Jan 7) between **19:00 and 21:00 CET** (which lands cleanly in New Zealand morning — Carl's local timezone — after HN/r/RTLSDR have smoke-tested the release binaries!).
> **Attachments / Links (ready!):**
> - Attach screenshot: `/home/ubuntu/cq/website/assets/shots/full-default-1x.png`
> - Direct video links (already live HTTP 200 on `cqradio.app` — or swap for YouTube URLs once uploaded):
>   - 47 s Trailer: `https://cqradio.app/assets/video/cq-trailer.mp4`
>   - 4m 43s Walkthrough (EN): `https://cqradio.app/assets/video/cq-howto-en.mp4`

---

## Primary Pitch Email

**Subject:** CQ v0.1.0-alpha.1 — Open-source single-binary Rust SDR receiver & web UI built around the RTL-SDR Blog V4

Hi Carl / RTL-SDR.com team,

I'm Pablo (**EA4JGC**, `IM99UF`), and I just published **CQ (`v0.1.0-alpha.1`)**, a free, open-source (`AGPL-3.0-or-later`, `cq-protocol` `MIT OR Apache-2.0`) single-binary Rust SDR engine (`cq-sentinel`) and web workstation (`CQ Studio`) tested on an **RTL-SDR Blog V4**.

- **Website:** https://cqradio.app
- **GitHub:** https://github.com/pescrv/cq
- **Prebuilt releases (`.deb`, `.rpm`, Linux/macOS arm64/Windows x64 + `SHA256SUMS`):** https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

### Why it may interest RTL-SDR.com readers
I built CQ to replace the usual chain of `rtl_tcp`, `ffmpeg`, `satdump`, `direwolf`, and Python scripts on headless Linux / Raspberry Pi receivers with one ~3 MB compressed Rust binary (zero accounts, zero cloud, zero external runtime dependencies):

- **Tested on real RTL-SDR Blog V4 hardware:**
  - **4.5-hour continuous soak** at `2.048 MSPS` (`rtl_tcp`) with **0 dropped blocks**, 8.5–9.0 MB RSS, and max audio gap 85 ms.
  - **Physical USB hot-unplug / replug recovery** on Linux (`rtlsdr://0` via `rtlsdr-nusb`): the same `serve` PID stayed alive with 0 dropped blocks and resumed live ADS-B decoding immediately (45 frames in 3 s after replug).
  - **Live ADS-B (1090 MHz)** off-air (406 messages in `serve`, 120 frames in 5 s HIL) and **NFM/CTCSS/SigMF v1.0.0** verified on local 70cm RF (`0.000%` WAV clipping).
  - **Meteor-M2 LRPT (72k):** 3,860 RS-valid CADUs on a full 15-min real capture; >99.9% pixel match vs SatDump on a 120 s slice (221 composite, curvature correction, `--tle` coastlines).
- **Verified against independent tools/captures:** FT8 vs WSJT-X `ft8sim` (50/50 at -15/-18 dB, 46/50 at -20 dB, 0 false positives), LoRa SF7–12 vs EPFL `gr-lora_sdr` (96/96 symbol match) + off-air Meshtastic SF11/250 kHz, and APRS vs Dire Wolf `gen_packets` (65/100 rising noise vs Dire Wolf's 72).
- **CQ Studio web UI:** Streams spectrum/waterfall/audio over a Thin-Stream WebSocket (80–300 KB/s) with three layouts — **Full** (3× Fs panoramic minimap, multi-VFO slices, Map + 48h Meteor passes), **Simple**, and touch-first **Field** (phone & handhelds/ROG Ally with Gamepad HUD). Anyone can try it without a dongle via `--device sim`.
- **Optional RX-only MCP server:** `cq-sentinel mcp` attaches cleanly to `serve` (stdio or authenticated `--http`) without exclusive USB lock fights.

Every decoder and hardware driver is clearly tagged in `README.md` and `docs/RF_VERIFICATION.md` by evidence tier (real RF vs. captures/oracles vs. synthetic-only; non-RTL-SDR drivers are explicitly marked scaffolding/untested).

**Videos (live on `cqradio.app`):**
- 47-second overview trailer: https://cqradio.app/assets/video/cq-trailer.mp4
- 4-minute practical walkthrough (repeaters, Meteor-M2, ADS-B, mobile/Field mode): https://cqradio.app/assets/video/cq-howto-en.mp4

Happy to share raw captures, screenshots, or answer any technical questions if you think this is worth a brief mention on the blog.

73 de Pablo (`EA4JGC`)
https://cqradio.app | https://github.com/pescrv/cq

---

## Polite 1-Time Follow-Up (only if no reply after 7–10 days, e.g., when shipping `v0.1.0-alpha.2`)

**Subject:** Re: CQ v0.1.0-alpha.1 — Quick update (`v0.1.0-alpha.2` / community feedback)

Hi Carl,

Just a quick follow-up in case my earlier note got buried in the New Year inbox — no worries at all if it's not a fit right now. Since opening the repo we've `[INSERT 1 CONCRETE UPDATE: e.g., patched X based on community feedback / added real pass capture / hit X testers on Linux & Pi]`.

Everything is still at https://cqradio.app and https://github.com/pescrv/cq. Thanks for everything you do for the SDR community!

73 de Pablo (`EA4JGC`)
