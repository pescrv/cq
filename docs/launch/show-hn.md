# Draft: Show HN

**Title:** Show HN: CQ – A ~15 MB single-binary Rust SDR engine with lock-free IQ ring buffer

---

`cq-sentinel` is a headless-first SDR engine written in Rust (`AGPL-3.0-or-later`; wire/protocol crate `cq-protocol` is `MIT OR Apache-2.0`). I started it because running a reliable RTL-SDR Blog V4 station on a Raspberry Pi meant gluing together `sdrpp`, `ffmpeg`, `satdump`, `direwolf`, and Python scripts.

A few architecture choices that may be interesting to HN:

- **Single binary (~15 MB, 0 external runtime deps)**: `rtl-sdr-blog` (`GPL-2.0-or-later`) is isolated behind an `SdrBackend` trait and feature flag so callers never depend on C specifics; proprietary SDR SDKs are never linked or `dlopen`ed directly (only via runtime `libSoapySDR`).
- **Lock-free IQ ring buffer**: producer USB thread never blocks on downstream demodulators, FFT, or disk sinks. Target: `0 dropped blocks` over 60 minutes at `2.4 MSPS` on Blog V4 (reproducible soak test in `benchmarks/`).
- **`DeviceArbiter` lease model**: multiple VFOs, CLI commands, and local clients share one physical tuner through explicit, deterministic leases instead of fighting over USB handles.
- **Clean-room decoders**: written from public specs (ITU, AX.25, ADS-B, WSJT spec, CCSDS) and benchmarked against `WSJT-X` (`jt9`), `Dire Wolf`, `readsb`/`dump1090`, and `SatDump` on downloadable SigMF fixtures.
- **Deterministic RX-only RPC/MCP**: exposes tuner/channel/decode state in the lineage of `rigctld` / Hamlib—strictly RX-only by default.
- **Optional desktop UI (`CQ Studio`)**: Tauri v2 + React 19 bundling the exact same single-hash `cq-sentinel` sidecar binary.

Huge respect to the upstream open-source RF ecosystem (**SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb**, **Hamlib**, **SoapySDR**).

Repo: https://github.com/pescrv/cq
Docs & benchmarks: https://cqradio.dev
