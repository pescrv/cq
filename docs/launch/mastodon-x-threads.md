# Launch Drafts: `mastodon.radio`, X (Twitter), & LinkedIn

---

## 1. `mastodon.radio` Post

> **Target window:** Tuesday, Jan 12, 2027 (or Tue Jan 5) at **15:00 CET**
> **Attachment:** 25–30 s real Blog V4 video clip OR `website/assets/shots/full-default-1x.png` (include alt-text!).

Just published **CQ (`v0.1.0-alpha.1`)** — an open-source, receive-only SDR engine (`cq-sentinel`, single ~3 MB Rust binary) + web UI (`CQ Studio`) built so a headless Linux/Pi RTL-SDR station doesn't need five glued-together daemons.

Verified so far on real RTL-SDR Blog V4 hardware:
• 4.5 h soak @ 2.048 MSPS: 0 dropped blocks, ~9 MB RAM
• Real physical USB unplug/replug recovery (0 drops, ADS-B resumes)
• Live ADS-B, NFM/CTCSS/SigMF, & Meteor-M2 LRPT 72k captures (3,860 RS-valid CADUs)
• Independent oracles: FT8 46/50 @ -20 dB (WSJT-X `ft8sim`), LoRa SF7–12 (96/96 EPFL match), APRS (Dire Wolf `gen_packets`)

Zero accounts, zero cloud, zero telemetry, honest `dBFS`/`SNR dB` units. Everything not yet hardware-tested is labeled clearly.

`AGPL-3.0-or-later` (`cq-protocol` `MIT OR Apache-2.0`). Huge thanks to `SDR++`, `SatDump`, `WSJT-X`, `Dire Wolf`, `Osmocom`, `RTL-SDR Blog`, and `bastibl/rtlsdr-nusb`.

Web: https://cqradio.app
Repo & releases: https://github.com/pescrv/cq

73 de EA4JGC (`IM99UF`)

#amateurradio #hamradio #sdr #rtlsdr #rustlang #opensource

---

## 2. X / Twitter Launch Options

> **Target window:**
> - **Option A (Recommended — "DecSIG-style" single-tweet + raw 35–45 s RF video):** Works even on a quiet weekend (e.g., **Sat Jan 2 / Sun Jan 3**) OR on **Tue Jan 5 / Tue Jan 12** at **14:30–15:00 CET**. On X, a 1-line factual post with a mesmerizing real RF waterfall video gets far higher bookmark/retweet velocity than a multi-tweet promo thread.
> - **Option B (6-tweet technical thread):** Best paired with Show HN on **Tue Jan 12** (or Tue Jan 5) at **15:00 CET**.

### Option A — Single-Tweet Punch + 40 s Raw RF Video (Recommended)

**Copy (choose one — zero emojis, zero hype):**
```text
CQ v0.1.0-alpha.1: single-binary Rust SDR engine + web/handheld workstation — 0-drop 4.5h soak, USB hot-replug recovery, ADS-B / Meteor LRPT / FT8 / LoRa (free, open source)

https://github.com/pescrv/cq
```
*(Or even shorter & cleaner:)*
```text
CQ v0.1.0-alpha.1: single-binary Rust SDR engine + web UI for RTL-SDR (free, open source)

https://github.com/pescrv/cq
```

**40-second raw video storyboard (start frame = full-screen live waterfall, NO logo intro!):**
1. **0–5 s:** Full-screen live RTL-SDR Blog V4 waterfall + cursor-anchored wheel zoom & 3× Fs minimap drag (stops the scroll immediately).
2. **5–15 s:** Live ADS-B aircraft appearing on Map + NFM/CTCSS audio/waterfall on local 70cm repeater.
3. **15–25 s:** Real physical USB unplug & replug of the dongle → `serve` stays alive (`0` dropped blocks) and ADS-B resumes live.
4. **25–35 s:** Meteor-M2 LRPT 221 composite image with `--tle` coastlines + `Field` mode (phone / ROG Ally Gamepad HUD).
5. **35–40 s:** Clean terminal cut: `cq-sentinel doctor` + `cqradio.app` URL.

*(Put `https://cqradio.app` + the honest 3-tier verification summary in a single reply underneath if the post takes off.)*

---

### Option B — Full 6-Tweet Technical Thread

> **Rule:** Put the video clip on **Tweet 1**, keep Tweet 1 punchy and visual.

**1/6**
I got tired of gluing together `rtl_tcp`, `ffmpeg`, `satdump`, `direwolf`, and Python scripts on a Raspberry Pi — only for one USB glitch to kill the whole station.

So I built **CQ** (`v0.1.0-alpha.1`): a single ~3 MB Rust SDR binary + modern web workstation. Open source, zero cloud, zero accounts.

[ATTACH 25–30s REAL BLOG V4 DEMO CLIP OR CQ STUDIO FULL SCREENSHOT]

**2/6**
What's actually proven on real RTL-SDR Blog V4 hardware (not just synthetic demos):
• 4.5-hour continuous soak @ 2.048 MSPS → 0 dropped blocks, 8.5–9.0 MB RSS
• Physical USB unplug & replug on Linux → same daemon PID stayed active, 0 drops, live ADS-B resumed
• Zero-alloc DSP hot path verified in CI

**3/6**
Built-in clean-room decoders checked against independent reference tools:
• ADS-B: live off-air (406 msgs in `serve`, 120 frames/5 s HIL)
• Meteor-M2 LRPT 72k: 3,860 RS-valid CADUs, >99.9% pixel match vs SatDump on 120 s slice (+ curvature correction & TLE coastlines)
• FT8: 50/50 @ -15/-18 dB, 46/50 @ -20 dB vs WSJT-X `ft8sim` (0 false positives)
• LoRa SF7–12: 96/96 match vs EPFL `gr-lora_sdr` + off-air Meshtastic

**4/6**
**CQ Studio** streams over a 80–300 KB/s Thin-Stream WebSocket with 3 layouts:
• Full (digit-scrubbable VFO, 3× Fs panoramic minimap, multi-VFO, Map + 48h Meteor passes)
• Simple (one-click lock strip)
• Field (touch-first phone + ROG Ally / Gamepad HUD)

No dongle? Try `--device sim`.

[ATTACH `website/assets/shots/field-tune-pad.webp` or `full-zoomed-in.webp` converted to PNG]

**5/6**
Also includes an optional RX-only **MCP server** (`cq-sentinel mcp`, stdio or token-authenticated HTTP) that attaches to the running daemon with zero USB lock fights — think `rigctld` for scripts and assistants.

And strict honesty: everything still synthetic or untested (HackRF, Airspy, Pluto, FT4, CW) is explicitly labeled in the README.

**6/6**
`AGPL-3.0-or-later` (`cq-protocol` `MIT OR Apache-2.0`). Prebuilt `.deb`, `.rpm`, Linux, macOS arm64, & Windows x64 binaries are live.

Standing on the shoulders of `SDR++`, `SatDump`, `WSJT-X`, `Dire Wolf`, `Osmocom`, `RTL-SDR Blog`, and `bastibl/rtlsdr-nusb`.

Web: https://cqradio.app
Code: https://github.com/pescrv/cq

73 de EA4JGC

---

## 3. LinkedIn Post (Wave 4 — Tuesday, Jan 19, 2027 at **08:45–09:30 CET**)

> **Note:** On LinkedIn, put the external link either in the body cleanly or as a first comment if you prefer reach — honestly, a direct link in the post with a great 1200×630 PNG screenshot works well for technical audiences and avoids annoying readers with "link in comments". Choose EN or ES based on your network!

### Version A — English (Systems & Open-Source Engineering Angle)

After months of late-night DSP debugging and real-world antenna testing, I've just open-sourced **CQ (`v0.1.0-alpha.1`)** — a single-binary Software Defined Radio engine (`cq-sentinel`) and web workstation (`CQ Studio`) written in Rust.

**The itch I wanted to scratch:**
Running an unattended SDR receiver on Linux or a Raspberry Pi usually means duct-taping half a dozen C++ tools, `ffmpeg`, and Python scripts together. One USB hiccup, and the pipeline dies silently.

**What I built instead:**
• **One ~3 MB native Rust binary** (`AGPL-3.0-or-later`, protocol crate `MIT OR Apache-2.0`), zero cloud, zero accounts, zero telemetry.
• **Zero-allocation DSP hot path** (64B-aligned IQ pool + lock-free `rtrb` ring buffers, CI-tested at 0 heap allocations). Held **8.5–9.0 MB RAM** and **0 dropped blocks** across a 4.5-hour live soak at 2.048 MSPS.
• **Real physical USB unplug/replug recovery** on an RTL-SDR Blog V4 (same PID stayed alive, 0 drops, live ADS-B resumed).
• **Clean-room decoders verified against independent reference tools** (WSJT-X `ft8sim`, SatDump, Dire Wolf, EPFL `gr-lora_sdr`) — plus an explicit 3-tier verification table showing what *isn't* hardware-verified yet.
• **Optional RX-only MCP server** attached to the single-owner `serve` daemon so scripts and AI assistants can query spectrum/decoders safely without hardware lock fights.

Built standing on the shoulders of open-source radio pioneers (`SDR++`, `SatDump`, `WSJT-X`, `Dire Wolf`, `Osmocom`, `RTL-SDR Blog`, and `rtlsdr-nusb`).

If you're into Rust, DSP, embedded Linux, or amateur radio, I'd love your feedback:
Website: https://cqradio.app
GitHub: https://github.com/pescrv/cq

#RustLang #OpenSource #DSP #SDR #EmbeddedLinux #AmateurRadio #SystemsEngineering

---

### Version B — Español (Enfoque Ingeniería + Open Source)

Acabo de publicar en código abierto **CQ (`v0.1.0-alpha.1`)**: un receptor de radio definida por software (SDR) en un único binario nativo de Rust (`cq-sentinel`) junto con una interfaz web moderna (`CQ Studio`).

El proyecto nació de una frustración real montando estaciones desatendidas en Linux / Raspberry Pi: encadenar `rtl_tcp`, `ffmpeg`, `satdump`, `direwolf` y scripts de Python funciona… hasta que un microcorte USB deja todo colgado en silencio.

Lo que incluye esta primera alfa pública (`AGPL-3.0-or-later`; `cq-protocol` `MIT OR Apache-2.0`):
• **Un único binario Rust (~3 MB comprimido)**, sin cuentas, sin nube y sin telemetría.
• **DSP en hot-path con 0 asignaciones en heap** (verificado en CI) y buffers lock-free: **4,5 horas continuas a 2,048 MSPS** en un RTL-SDR Blog V4 con **0 bloques perdidos** y ~9 MB de RAM.
• **Recuperación real ante desconexión/reconexión física USB** sin tirar el demonio ni perder bloques.
• **Decodificadores verificados contra herramientas de referencia** (ADS-B en aire real, Meteor-M2 LRPT vs SatDump, FT8 vs WSJT-X `ft8sim`, LoRa vs EPFL `gr-lora_sdr`, APRS vs Dire Wolf) y una matriz honesta de qué está probado en RF real y qué sigue en fase sintética.
• **Servidor MCP opcional (solo recepción)** conectado al demonio para automatización y asistentes sin conflictos por el dongle USB.

Web (en español): https://cqradio.app/es/
Código y binarios (`.deb`, `.rpm`, Linux, macOS, Windows): https://github.com/pescrv/cq

73 de EA4JGC.

#Rust #OpenSource #SDR #Radioaficion #DSP #Linux #IngenieriaDeSoftware
