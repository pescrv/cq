# Draft: Show HN

> **Draft, not publishable.** Corrected to the state at `89fced2` ([audit](../qa/WAVE_1_31_AUDIT.md)). Do not publish until the repo is public and real clips exist. Anything listed as planned is not implemented.

**Title:** Show HN: CQ – an early single-binary Rust SDR engine

---

`cq-sentinel` is a headless-first SDR engine in Rust (`AGPL-3.0-or-later`; `cq-protocol` is `MIT OR Apache-2.0`). I started it because a reliable RTL-SDR station on a Raspberry Pi meant gluing many tools together.

- Works: `spectrum`, `scan`, `record` on real hardware via `rtl_tcp`; ADS-B decoding from a real capture.
- Partial: APRS (55/100 on Dire Wolf `gen_packets` rising-noise audio), FT8 (WSJT-X `ft8sim`: 10/10 at -15 dB, 2/10 at -18 dB); waterfall in CQ Studio.
- Not yet: live audio and decoders in `serve`, MCP on real hardware, `watch`, native USB, soak test, signed releases.

Design points: hardware behind an `SdrBackend` trait, a `DeviceArbiter` lease model for sharing one tuner, decoders written from public specs, RX-only by default. Our decoder test vectors come from our own encoders, so they only show self-consistency; the numbers above come from independent generators.

Repo: https://github.com/pescrv/cq
