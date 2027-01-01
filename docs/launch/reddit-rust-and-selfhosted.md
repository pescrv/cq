# Launch Drafts: `r/rust`, `r/selfhosted` / `r/homelab`, & This Week in Rust

---

## 1. `r/rust`

> **Target window:** Wednesday, Jan 13, 2027 (or Wed Jan 6) at **15:00 CET / 09:00 EST**
> **Angle:** Systems engineering in Rust — zero-alloc hot-path DSP, lock-free `rtrb` SPSC ring buffers, clean-room decoders, and native `nusb` USB hot-replug recovery.

**Title:** `CQ (v0.1.0-alpha.1): A zero-alloc hot-path SDR engine, clean-room decoders, and web workstation in Rust`

**Body:**

Hi r/rust,

I just open-sourced **CQ** (`AGPL-3.0-or-later`; `cq-protocol` is `MIT OR Apache-2.0`), a receive-only Software Defined Radio engine (`cq-sentinel`) and web UI (`CQ Studio`) written as a 6-crate Rust workspace.

- **Repo:** https://github.com/pescrv/cq
- **Website:** https://cqradio.app
- **Release (`v0.1.0-alpha.1`):** https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

### Why Rust for SDR?
Most SDR setups glue together C/C++ daemons, Python scripts, `ffmpeg`, and OpenGL GUI plugins. Rust gave us a single ~3 MB compressed binary with deterministic memory behavior and clean isolation between hardware, DSP, decoders, and protocol layers:

```text
cq-protocol (MIT OR Apache-2.0) — wire frames, Thin-Stream WS, MCP schemas
cq-dsp                          — rustfft, SIMD half-band cascade (pulp), Farrow resampler, DNR
cq-hw                           — SdrBackend trait: native USB (rtlsdr-nusb) + rtl_tcp + SimDevice
cq-decoders                     — clean-room ADS-B, FT8, APRS, LoRa, Meteor-M2 LRPT, AIS, POCSAG...
cq-engine                       — DeviceArbiter (multi-VFO leases, AudioChain, SigMF sink)
cq-sentinel                     — single binary CLI + daemon + RX-only MCP server
```

### Interesting Rust / systems details
- **Zero-alloc DSP hot path (CI-tested):** `crates/cq-dsp/tests/zero_alloc.rs` asserts **0 heap allocations** over 200 full iterations through the 64B-aligned `IqBlock` pool, NCO, FFT waterfall, half-band decimation cascade, FM/AM/SSB/CW demods, Farrow fractional resampler, and Wiener DNR.
- **Bounded memory under continuous RF load:** A 4.5-hour continuous soak at `2.048 MSPS` on an RTL-SDR Blog V4 held **8.5–9.0 MB RSS** with **0 dropped blocks** across DSP, decoder, and audio `rtrb` SPSC rings.
- **USB hot-unplug/replug recovery:** Built on `vendor/rtlsdr-nusb` (huge credit to `bastibl`). Physically unplugging and replugging the USB dongle on Linux (`Dev 022 → 023`) keeps the `serve` PID alive with 0 dropped blocks and automatically resumes live ADS-B decoding.
- **Independent oracle verification:** Rather than trusting only our own test vectors, we verify against upstream reference tools: WSJT-X `ft8sim` (50/50 at -15/-18 dB, 46/50 at -20 dB, 0 false positives), EPFL `gr-lora_sdr` (96/96 symbol match), Dire Wolf `gen_packets` (65/100 rising noise vs Dire Wolf's 72), and SatDump (>99.9% pixel match on a 120 s Meteor-M2 LRPT slice; 3,860 RS-valid CADUs on a full 15-min capture).
- **Try it without hardware:** `cargo run --release -p cq-sentinel -- serve --device sim --port 5259`

Alpha caveats: only RTL-SDR (`rtlsdr://` and `rtl_tcp://`) is hardware-verified today; HackRF/Airspy/PlutoSDR/SoapySDR are scaffolding, and a few decoders (FT4/CW/VOR/NOAA APT) are synthetic-only.

I'd love code review, DSP optimization ideas (especially Cortex-A53 / Raspberry Pi 3B+ ADS-B throughput!), or feedback on the workspace architecture.

---

## 2. `r/selfhosted` / `r/homelab`

> **Target window:** Sunday, Jan 10, 2027 (or Sun Jan 17) at **16:00 CET / 10:00 EST**
> **Angle:** Self-hosted headless receiver over LAN/VPN, ~9 MB RAM, zero cloud, optional MCP for local assistants.
> **Media to attach:** Upload `/mnt/data/cq/launch/clips/cq-4-movil-en.mp4` (20.3 s, 1.3 MB — "Radio by the antenna, screen on your phone") or `/home/ubuntu/cq/website/assets/video/cq-trailer.mp4` (47 s, 14 MB)!

**Title:** `CQ: Self-hosted, single-binary Rust SDR server + web UI for tracking aircraft, weather satellites, and radio from a $30 USB dongle (~9 MB RAM, zero cloud)`

**Body:**

Hey r/selfhosted,

If you've ever plugged a $30 RTL-SDR USB dongle into a Raspberry Pi or homelab box and wanted a clean, modern, self-hosted web UI + CLI without maintaining five separate containers/scripts (`dump1090`, `rtl_tcp`, `satdump`, `direwolf`, `openwebrx`), I just released **CQ (`v0.1.0-alpha.1`)** under `AGPL-3.0-or-later`.

- **Repo:** https://github.com/pescrv/cq
- **Website:** https://cqradio.app
- **Releases (`.deb`/`.rpm` for amd64 & arm64, plus Linux/macOS/Windows archives):** https://github.com/pescrv/cq/releases/tag/v0.1.0-alpha.1

### Why it fits a homelab nicely
- **Tiny footprint:** ~3 MB compressed Rust binary. Measured **8.5–9.0 MB RSS** during a 4.5-hour continuous soak at 2.048 MSPS with **0 dropped blocks**.
- **Zero accounts, zero telemetry, zero cloud:** Everything runs locally on your LAN or over Tailscale. Non-loopback binds require an explicit `CQ_SERVE_TOKEN` plus Origin checks.
- **Thin-Stream Web UI (`CQ Studio`):** Streams spectrum, waterfall, audio, and decoded targets over WebSocket at **80–300 KB/s** — smooth on desktop (`Full` / `Simple`) and phone/tablet (`Field` touch mode).
- **Resilient unattended operation:** Tested by physically unplugging and replugging the USB SDR dongle — the daemon stays running on the same PID with 0 drops and resumes decoding automatically.
- **Optional RX-only MCP server:** `cq-sentinel mcp` attaches cleanly to the running `serve` daemon (stdio or token-authenticated `--http`) so local automations or AI clients can query recent aircraft/radio activity without touching the hardware directly.
- **Try before buying hardware:** Pass `--device sim` to spin up the backend and web UI with zero USB hardware attached.

It's a public alpha (`v0.1.0-alpha.1`) — RTL-SDR + ADS-B + NFM + Meteor-M2 LRPT captures are real-RF verified; other SDR hardware drivers (HackRF/Airspy/Pluto) and a native desktop bundle are on the roadmap.

Happy to answer any homelab / Pi / Tailscale deployment questions!

---

## 3. This Week in Rust (`PR` to `rust-lang/this-week-in-rust`)

> **Target window:** Submit PR on **Sunday Jan 10 or Monday Jan 11, 2027** (before Tuesday UTC cutoff for Wednesday's issue) under `Project/Tooling Updates` or `Call for Participation`.

**Markdown entry (under `Project/Tooling Updates`):**
```markdown
* [CQ v0.1.0-alpha.1 — Receive-only SDR engine (`cq-sentinel`), zero-alloc DSP workspace, and web workstation (`CQ Studio`) in Rust](https://github.com/pescrv/cq)
```

**Optional entry (under `Call for Participation` — once you open 1–2 `good first issue` / `help wanted` issues like Pi 3B+ ADS-B profiling or bandplan TOML entries):**
```markdown
* [CQ — Profile & optimize ADS-B 1090ES decoder for Raspberry Pi / Cortex-A53](https://github.com/pescrv/cq/issues/<ISSUE_NUMBER>)
```
