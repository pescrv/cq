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

## 2. X / Twitter Launch & 2-Week Video Drip Plan

> **Why drip works:** You now have a **47 s cinema trailer (`cq-trailer.mp4`)** plus **5 standalone 16–25 s feature clips (`cq-1..5`)** in EN & ES. Post the trailer as a crisp 1-line DecSIG-style launch tweet, then drip one feature clip every 2–3 days!
> **Files ready to upload (all 1920×1080, H.264 + AAC, ≤14 MB):**
> - Hero Trailer (47 s, 14 MB): `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4`
> - Thematic Clips (0.8–3.4 MB): `/mnt/data/cq/launch/clips/cq-{1..5}-{en,es}.mp4`

### Day 1 Hero Tweet (Ready TODAY Fri Jan 1 at 17:00–20:00 CET, or Tue Jan 5 at 14:30 CET)

**Video to attach:** `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (47 s, 14 MB)

**Copy (choose one — zero emojis, zero hype):**
```text
CQ v0.1.0-alpha.1: single-binary Rust SDR engine + web workstation for RTL-SDR — 3 MB download, zero cloud, zero accounts (free, open source)

https://github.com/pescrv/cq
```
*(Or ultra-minimal DecSIG style:)*
```text
CQ v0.1.0-alpha.1: single-binary Rust SDR receiver & web UI (free, open source)

https://github.com/pescrv/cq
```

**Immediate self-reply (only after posting, for people who want walkthrough + docs):**
```text
Site, docs & 4-minute walkthrough video (EN/ES): https://cqradio.app

Everything is tagged by real-RF vs capture vs synthetic verification tier in the README. Standing on the shoulders of SDR++, SatDump, WSJT-X, Dire Wolf, Osmocom, RTL-SDR Blog & rtlsdr-nusb. 73 de EA4JGC
```

---

### Follow-Up Video Drips (Space 1 Clip Every 2–3 Days, 16:00–19:00 CET)

1. **Drip #1 (Sun Jan 3) — Aircraft / ADS-B (`cq-2-aviones-en.mp4`, 21 s, 2.0 MB):**
   - **EN:** `Aircraft broadcast their position on 1090 MHz. A short antenna and an RTL-SDR put them on a map, with altitude, speed and heading. CQ, open source. (Real recording from Dublin.) https://cqradio.app`
   - **ES:** `Los aviones emiten su posición en 1090 MHz. Con una antena corta y un RTL-SDR los ves en un mapa, con altura, velocidad y rumbo. CQ, código abierto. (Grabación real de Dublín.) https://cqradio.app/es/`
2. **Drip #2 (Tue Jan 5 — Show HN day!) — Meteor-M2 Weather Satellites (`cq-3-meteor-en.mp4`, 25.5 s, 3.3 MB):**
   - **EN:** `This picture of Earth came down from a Meteor-M weather satellite and was decoded by CQ. How it works today: record the pass, decode afterwards. A live picture is still to come. https://cqradio.app`
   - **ES:** `Esta imagen de la Tierra bajó de un satélite meteorológico Meteor-M y la decodificó CQ. Hoy funciona así: grabas el pase y decodificas después. La imagen en directo aún está pendiente. https://cqradio.app/es/`
3. **Drip #3 (Sat Jan 9) — Mobile / Remote Browser (`cq-4-movil-en.mp4`, 20.3 s, 1.3 MB):**
   - **EN:** `Radio by the antenna, screen on your phone. cq-sentinel receives, CQ Studio opens in the browser. For remote use, go through a VPN. Alpha, not yet tested on a Raspberry Pi. https://cqradio.app`
   - **ES:** `La radio junto a la antena, la pantalla en el móvil. cq-sentinel recibe y CQ Studio se abre en el navegador. Para usarlo a distancia, mejor por VPN. Alfa, aún sin probar en una Raspberry Pi. https://cqradio.app/es/`
4. **Drip #4 (Tue Jan 12) — Local Repeaters (`cq-1-repetidores-en.mp4`, 24.4 s, 2.9 MB):**
   - **EN:** `What's on your local repeaters? With an RTL-SDR USB stick and CQ: type the frequency, turn audio on, save the channel. Receive only, open source, alpha. (Simulated signal in the clip.) https://cqradio.app`
   - **ES:** `¿Qué se oye en los repetidores de tu zona? Con un receptor USB RTL-SDR y CQ: escribes la frecuencia, activas el audio y guardas el canal. Solo recepción, código abierto, en alfa. (En el clip, señal simulada.) https://cqradio.app/es/`
5. **Drip #5 (Thu Jan 14) — Satellite Pass Predictor (`cq-5-pases-en.mp4`, 16.5 s, 0.8 MB):**
   - **EN:** `When does the weather satellite fly over you? One CQ command, or the Meteor tab in CQ Studio, lists the next passes with time and elevation. https://cqradio.app`
   - **ES:** `¿Cuándo pasa el satélite meteorológico por encima de ti? Un comando de CQ, o la pestaña Meteor de CQ Studio, te da la lista de pases con hora y altura. https://cqradio.app/es/`

---

### Optional Alternative — Full 6-Tweet Technical Thread (If pairing with Show HN)

> **Video for Tweet 1:** `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4`
> **Video for Tweet 4:** `/mnt/data/cq/launch/clips/cq-4-movil-en.mp4`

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
