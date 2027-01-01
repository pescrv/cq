# Borradores de Lanzamiento: Comunidad EA / URE / Telegram & Discord (Español)

> **Mejor momento:** **Jueves 14 de enero de 2027** (o **jueves 7 de enero**, evitando el 5–6 de enero por Cabalgata y Día de Reyes) entre las **19:00 y 21:00 CET** (cuando los radioaficionados españoles revisan foros y grupos tras el trabajo).
> **Web en español:** `https://cqradio.app/es/`

---

## 1. Foro URE (`foro.ure.es`) / Asociaciones y Radioclubs EA

**Título:** `CQ (v0.1.0-alpha.1): receptor SDR libre en Rust (un solo binario + interfaz web) para Linux / Raspberry Pi`

**Cuerpo:**

Hola colegas,

Soy Pablo, **EA4JGC** (`IM99UF`). Os comparto que acabo de hacer público **CQ (`v0.1.0-alpha.1`)**, un proyecto de software libre (**AGPL-3.0-or-later**, protocolo `cq-protocol` bajo **MIT OR Apache-2.0**) que llevo desarrollando para poder operar una estación receptora SDR (solo RX) en Linux o Raspberry Pi sin tener que encadenar `rtl_tcp`, `ffmpeg`, `satdump`, `direwolf` y mil scripts de Python.

- **Web en español:** https://cqradio.app/es/
- **Tráiler (47 s) y vídeo guía paso a paso en español (4m 43s):** https://cqradio.app/assets/video/cq-trailer.mp4 · https://cqradio.app/assets/video/cq-howto-es.mp4
- **Código y descargas (`.deb`, `.rpm`, Linux, macOS Apple Silicon y Windows):** https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

### Qué aporta CQ
- **Un único binario nativo en Rust (`cq-sentinel`, ~3 MB comprimido):** sin cuentas, sin nube, sin telemetría y 100 % offline.
- **Interfaz web `CQ Studio` (Thin-Stream 80–300 KB/s):** permite dejar el pincho RTL-SDR en una Raspberry Pi o mini-PC junto a la antena y escuchar/ver cascada desde el portátil, el móvil o una tablet por red local o Tailscale. Incluye modo **Full** (minimapa 3× Fs, multi-VFO, mapa y pases de Meteor a 48 h), **Simple** y **Field** (táctil). También se puede probar sin hardware con `--device sim`.
- **Unidades honestas:** solo `dBFS` y `SNR dB` (nada de unidades S inventadas) y grabación IQ estándar en **SigMF v1.0.0**.
- **Estabilidad probada en hardware real (RTL-SDR Blog V4):**
  - Prueba continua de **4,5 horas a 2,048 MSPS**: **0 bloques perdidos** y ~9 MB de RAM.
  - **Desconexión y reconexión física del USB en caliente** en Linux: el proceso sigue vivo con 0 bloques perdidos y retoma la decodificación ADS-B automáticamente.

### Estado real y honesto de los decodificadores (`v0.1.0-alpha.1`)
- **Probado en RF real / hardware:** RTL-SDR (`rtlsdr://` USB nativo y `rtl_tcp://`), **NFM + CTCSS** (probado en repetidor local de 70 cm en `438.650 MHz`, 0 % clipping en WAV), **ADS-B** en aire real (406 mensajes en `serve`), y **Meteor-M2 LRPT (72k)** sobre captura real de 15 min (3.860 CADUs válidos con RS; >99,9 % de coincidencia de píxeles frente a SatDump en un corte de 120 s, composición 221, corrección de curvatura y costas por `--tle`).
- **Probado contra herramientas de referencia / capturas reales:** **FT8** con `ft8sim` de WSJT-X (50/50 a -15/-18 dB, 46/50 a -20 dB, 0 falsos positivos), **APRS** con `gen_packets` de Dire Wolf (65/100 en ruido creciente frente a 72 de Dire Wolf), **LoRa SF7–12** (96/96 símbolos frente a EPFL `gr-lora_sdr` + capturas Meshtastic).
- **Aún sintético / pendiente de hardware real:** FT4, CW, VOR, NOAA APT (satélites retirados; solo replay); otros receptores (Airspy, HackRF, PlutoSDR, SoapySDR) están aún en esqueleto sin probar en hardware.

### Cómo puede ayudar cualquier radioaficionado (sin saber programar)
El plan de bandas de España / IARU Región 1 (`CNAF`) está en un archivo de texto sencillo (`bandplans/itu-r1-es.toml`). Si detectáis algún segmento desactualizado, queréis probarlo en vuestra Raspberry Pi o mandar la salida de `cq-sentinel doctor --json` con vuestro pincho RTL-SDR, hay plantillas de *issues* pensadas específicamente para colegas sin usar Git ni Rust.

Agradecimiento enorme a los gigantes sobre los que se apoya la comunidad: **WSJT-X** (K1JT y equipo), **Dire Wolf** (WB2OSZ), **SDR++**, **SatDump**, **Osmocom**, **RTL-SDR Blog**, **readsb** y **Hamlib**.

¡Cualquier comentario o prueba en vuestro cuarto de radio es bienvenido!

73 de **EA4JGC** (`IM99UF`)

---

## 2. Mensaje Corto para Grupos de Telegram / WhatsApp / Discord (EA Radioafición / SDR)

> Ideal para grupos locales EA, canales de SDR/Satélites en Telegram o Discord (breve, directo, sin parecer spam).
> **Vídeo recomendado para adjuntar directamente en Telegram/Discord:** `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (47 s, 14 MB) o `/mnt/data/cq/launch/clips/cq-3-meteor-es.mp4` (25 s, 3,4 MB) o `/mnt/data/cq/artifacts/social/meteor-n2-4-formandose.gif` (GIF 4,6 MB).

¡Hola a todos! 73 de EA4JGC.

Quería compartir con vosotros que acabo de liberar en open source (`AGPL-3.0`) **CQ (`v0.1.0-alpha.1`)**, un receptor SDR en un único binario de Rust (`cq-sentinel`) + interfaz web (`CQ Studio`) pensado para estaciones desatendidas en Linux / Raspberry Pi con RTL-SDR (sin cuentas ni nube).

De momento probado en RF real con Blog V4 (4,5 h a 2,048 MSPS con 0 bloques perdidos, reconexión USB en caliente, ADS-B, NFM/CTCSS en 70 cm y capturas Meteor-M2 LRPT), además de FT8/APRS/LoRa verificados contra WSJT-X, Dire Wolf y `gr-lora_sdr`. Se puede probar incluso sin dongle con `--device sim`.

Web (ES): https://cqradio.app/es/
GitHub y binarios (`.deb`/`.rpm`/macOS/Win): https://github.com/pescrv/cq

Si alguien se anima a probarlo en una Pi o revisar el plan de bandas de España (`bandplans/itu-r1-es.toml`), ¡se agradece un montón el feedback! 73
