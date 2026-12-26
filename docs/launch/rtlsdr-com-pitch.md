# Draft: RTL-SDR.com Editorial Pitch

> **Draft, not publishable.** Corrected to the state at `89fced2` ([audit](../qa/WAVE_1_31_AUDIT.md)). Do not publish until the repo is public and real clips exist. Anything listed as planned is not implemented.

> Send only after `v0.1`/`v0.2` gates in [`ROADMAP.md`](../../ROADMAP.md) are met.

**Subject:** Open-source Rust SDR engine (`cq-sentinel`) for the RTL-SDR Blog V4

---

Hi Carl / RTL-SDR.com team,

I'm Pablo (`EA4JGC`, `IM99UF`), building **CQ** (`github.com/pescrv/cq`), an AGPL-3.0-or-later Rust SDR engine and CLI with an optional UI.

- Works: `spectrum`, `scan`, `record` on real hardware via `rtl_tcp`; ADS-B decoding from a real capture.
- Partial: APRS (55/100 on Dire Wolf `gen_packets` rising-noise audio), FT8 (WSJT-X `ft8sim`: 10/10 at -15 dB, 2/10 at -18 dB); waterfall in CQ Studio.
- Not yet: live audio and decoders in `serve`, MCP on real hardware, `watch`, native USB, soak test, signed releases.

Links to insert when they exist: hardware matrix, benchmarks and SigMF fixtures, real capture clip.

73 de EA4JGC
