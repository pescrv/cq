# Drafts: `mastodon.radio` & X Threads

> Only publish once real hardware runs are recorded (20–30 s clips, zero Sandbox waterfalls presented as real RF).

---

## `mastodon.radio` Post (Single + Clip)

Plug in an RTL-SDR Blog V4, run `cq-sentinel doctor`, watch the live waterfall, and decode real APRS / FT8 from a single ~15 MB Rust binary.

- AGPL-3.0-or-later (`cq-protocol` MIT/Apache-2.0)
- `0 dropped blocks` over 60 min @ `2.4 MSPS` (Blog V4 soak)
- Benchmarks vs `WSJT-X`, `Dire Wolf`, `readsb`, `SatDump` with downloadable SigMF fixtures
- Huge thanks to all those upstream projects + `SDR++`, `rtl-sdr-blog`, `Hamlib`, `SoapySDR`

`https://cqradio.dev` · `https://github.com/pescrv/cq`

#amateurradio #hamradio #sdr #rtlsdr #rustlang

---

## X / Short Thread (4 Posts)

1/ I built **CQ** (`cq-sentinel`) so I could stop chaining `sdrpp` + `ffmpeg` + `satdump` + Python on a Raspberry Pi. One ~15 MB Rust binary, 0 external runtime deps, built for RTL-SDR Blog V4 stability.
[Attach 20–30 s real-hardware clip: plug in V4 → `doctor` → live waterfall → real APRS/FT8 decode]

2/ Architecture highlights:
- Lock-free IQ ring buffer (`0 dropped blocks` in 60-min @ `2.4 MSPS` soak)
- `DeviceArbiter` lease model for multi-VFO sharing
- Deterministic RX-only RPC/MCP (in the lineage of `rigctld` / Hamlib)
- Optional Tauri v2 desktop UI (`CQ Studio`) bundling the exact same binary

3/ Credibility over hype: reproducible `benchmarks/` with downloadable SigMF captures vs `WSJT-X` (`jt9`), `Dire Wolf` (WA8LMF CD), `readsb`/`dump1090`, and `SatDump` — plus an honest "what does NOT work yet" matrix.

4/ AGPL-3.0-or-later (`cq-protocol` MIT/Apache-2.0). Forever free, account-free, zero-telemetry core. Standing on the shoulders of **SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb**, **SoapySDR**, and **Hamlib**.
https://cqradio.dev · https://github.com/pescrv/cq
