# Launch Draft: Show HN

> **Target window:** Tuesday, Jan 5, 2027 at **14:30 CET (Madrid) / 08:30 EST** (X launch thread follows at **14:40 CET**)
> **Submit URL:** `https://github.com/pescrv/cq`
> **Rule:** Rewrite the script below in your own voice before posting (HN guidelines ask for first-hand comments written by the author). Post it within 60 seconds of submitting.

---

## Submission Title (<= 80 chars)

**Recommended:**
`Show HN: CQ – Receive-only Rust SDR receiver for RTL-SDR, with a web UI`

**Alternative:**
`Show HN: CQ – A local RTL-SDR receiver in Rust for tracking aircraft and radio`

---

## Immediate Author Comment (guion — reescribir con la voz de Pablo)

> Nota: este texto es un guion base (~350 palabras) para que Pablo lo reescriba con su propia voz antes de publicarlo, siguiendo las normas de HN. Está en formato plano de HN (sin `###`, sin `**`, sin backticks; código indentado con 2 espacios).

Hi HN, I'm Pablo (EA4JGC), an amateur radio operator in Madrid. I wanted to leave a radio listening at home and see what it received from a browser, without assembling a chain of separate tools and cron scripts. CQ is what I built: a receive-only SDR receiver and web workstation for RTL-SDR. It's an alpha (v0.1.0-alpha.1).

A single process, cq-sentinel, owns the dongle or reads IQ from rtl_tcp. The CLI, the web UI (CQ Studio) and an optional MCP server all connect to that process as clients, so they don't fight over the USB device. I used Rust because the DSP processes a continuous IQ stream: samples go through preallocated buffers and ring buffers, and a test checks that the DSP hot path makes no heap allocations. The receiver is a single binary, but CQ Studio is a separate app that currently needs Node.js and a development server.

Overnight on Dec 30-31, a Raspberry Pi 3B at home streamed IQ via rtl_tcp to cq-sentinel running on my NAS. It decoded 13,804 ADS-B messages from 118 aircraft, ACARS from AA0068 (Miami to Madrid), and 2 DMR frames. Since Dec 31, a separate FM repeater sweep built on cq-sentinel has been running on the Pi itself; on Jan 1 it captured audio from two local repeaters.

Live off-air ADS-B, ACARS and NFM are verified. FT8 has been checked against WSJT-X's ft8sim. FT4, CW and VOR haven't been verified on real signals. Only RTL-SDR has been tested with real hardware; the other SDR drivers are scaffolding. My Pi runs a 32-bit OS, so these tests don't verify the published ARM64 build. The macOS and Windows binaries are unsigned.

To try the receiver without a dongle, download a binary and run:
  cq-sentinel serve --port 5259 --device sim --freq 145.5M

The core is AGPL-3.0-or-later and the protocol crate is MIT or Apache-2.0. It builds on the work of SDR++, SatDump, WSJT-X, Dire Wolf, Osmocom and others credited in the README. I'm still learning a lot about radio, and I'd like to hear where this falls short compared with the tools you already use.

---

## Preguntas probables (FAQ — respuestas cortas y honestas)

**Why not SDR++ / OpenWebRX / readsb / SatDump?**
They're great and more mature at what they each do (and SDR++, SatDump, WSJT-X, Dire Wolf, Osmocom, etc. are explicitly credited in the README). CQ is an attempt to combine a headless receive daemon, CLI, clean-room Rust decoders, and an optional web UI around one process that owns the dongle, without gluing separate Python/ffmpeg/daemon pipelines together.

**Does it work on a Raspberry Pi?**
Yes, tested on a Pi 3B in two roles: (1) streaming IQ over `rtl_tcp` to `cq-sentinel` running on a NAS overnight on Dec 30–31, 2026 (13,804 ADS-B messages from 118 aircraft, ACARS from `AA0068` Miami→Madrid, and 2 DMR frames); and (2) running a local 32-bit `armv7l` (`armhf`) build of `cq-sentinel` (`0.0.1`) directly on the Pi for an FM repeater sweep since Dec 31 (captured `EA4CZR-R` and `ED4YAJ` on Jan 1). Caveats from the Pi 3B runs: HF (<24 MHz) failed, a quoting bug in the wrapper script triggered restarts, and the Pi logged undervoltage warnings.

**What about the published ARM64 binary?**
Not tested on a Raspberry Pi yet. The Pi 3B runs a 32-bit `armhf` OS, so the field runs only verify the local 32-bit build and the `rtl_tcp` streaming setup. The `v0.1.0-alpha.1` `arm64` build is built in CI and has been smoke-tested with `--device sim` on an `aarch64` Linux host, not on Pi hardware with a dongle.

**How stable is it?**
On desktop Linux (Bazzite) with an RTL-SDR Blog V4 via `rtl_tcp`, a 4.5-hour continuous soak at 2.048 MSPS held 8.5–9.0 MB RSS with 0 dropped blocks, and a physical USB unplug/replug test on native `rtlsdr://0` (`Dev 022 → 023`) kept the same `serve` PID alive and resumed live ADS-B decoding. On the Pi 3B, it ran overnight, though with the wrapper-script restart bug and undervoltage warnings mentioned above. It's still an alpha (`v0.1.0-alpha.1`).

**Was this built with AI?**
Yes, with human review and verification gates. The rules and disclosure policy are documented in [`AI_POLICY.md`](../../AI_POLICY.md): mandatory disclosure in PRs, full human understanding of every line, and deterministic tests for DSP/decoders (zero-alloc test, soak, USB replug, WSJT-X `ft8sim`, SatDump comparison, EPFL `gr-lora_sdr`, Dire Wolf `gen_packets`).

**Why does a radio receiver have MCP?**
It's completely optional (`cq-sentinel mcp` doesn't start unless you run it) and strictly receive-only. Think of it as a typed RPC layer in the `rigctld`/Hamlib lineage: it attaches to the running `serve` daemon over stdio or token-authenticated HTTP (`--http`) so scripts or assistants can ask what was decoded or check the spectrum without opening the dongle directly or ever transmitting. Decoded RF payloads are treated as untrusted data.

**"Single binary" — doesn't CQ Studio need Node.js?**
Yes, right now. The receiver (`cq-sentinel`) is a single native Rust binary (~3 MB compressed). CQ Studio (`apps/cq-studio`) is a separate React/TypeScript web app that currently runs via `npm ci && npm run dev` with Node.js. A standalone desktop bundle (Tauri v2) and a hosted/packaged frontend are not shipped in `v0.1.0-alpha.1`.

**Is it safe to expose on a network?**
By default `serve` binds to `127.0.0.1` only (`:5259` WS, `:4532` `rigctl`). Binding outside loopback requires `CQ_SERVE_TOKEN` (no CLI flag, env var only, at least 16 chars), and non-local browser origins require `--allow-origin`. `ws://` is unencrypted, so for remote access use Tailscale/VPN or a TLS reverse proxy, and never expose `:5259` or `:4532` unauthenticated to the public internet.

**Is receiving ACARS legal?**
CQ is receive-only. Whether monitoring ACARS (or other VHF airband/utility traffic) is permitted depends on your local jurisdiction — rules in the US, UK, and EU countries differ, especially around sharing or acting on decoded messages. Check your local regulations before listening.

**Why AGPL-3.0-or-later?**
Optional linking with `rtl-sdr-blog` (`GPL-2.0-or-later`) already points to copyleft, and AGPL closes the SaaS loophole for `serve`/`mcp`. The wire protocol and MCP schemas crate (`cq-protocol`) is dual-licensed `MIT OR Apache-2.0` so anyone can write clients under any license.

**Why are the macOS and Windows binaries unsigned, and what about WinUSB?**
It's an indie `v0.1.0-alpha.1` release. On macOS, run `xattr -d com.apple.quarantine ./cq-sentinel` (or build from source) until notarization is funded. On Windows, SignPath OSS code signing is planned now that the repo is public; for native RTL-SDR USB access on Windows, the dongle needs the WinUSB driver (typically installed via Zadig).

**Do HackRF, Airspy, PlutoSDR, or SoapySDR work?**
No — only RTL-SDR (`rtlsdr://` native USB and `rtl_tcp://`) has been tested with real hardware. PlutoSDR and SpyServer only have mock-server tests, and HackRF, Airspy, and SoapySDR are currently feature-gated scaffolding and not verified on real devices.
