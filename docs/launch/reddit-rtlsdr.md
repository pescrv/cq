# Draft: r/RTLSDR & r/SDR Launch Post

> **Draft, not publishable.** Corrected to the state at `89fced2` ([audit](../qa/WAVE_1_31_AUDIT.md)). Do not publish until the repo is public and real clips exist. Anything listed as planned is not implemented.

**Title:** CQ (`cq-sentinel`): an early single-binary Rust SDR engine + CLI

---

I got tired of wiring together `sdrpp`, `ffmpeg`, `satdump`, `direwolf` and Python scripts on a Raspberry Pi, so I started **CQ** (`github.com/pescrv/cq`, AGPL-3.0-or-later, `cq-protocol` MIT/Apache-2.0). It talks to the Blog V4 through `rtl_tcp` for now.

### Where it stands
- Works: `spectrum`, `scan`, `record` on real hardware via `rtl_tcp`; ADS-B decoding from a real capture.
- Partial: APRS (55/100 on Dire Wolf `gen_packets` rising-noise audio), FT8 (WSJT-X `ft8sim`: 10/10 at -15 dB, 2/10 at -18 dB); waterfall in CQ Studio.
- Not yet: live audio and decoders in `serve`, MCP on real hardware, `watch`, native USB, soak test, signed releases.

### Proof (insert before posting)
- [ ] Real antenna and Blog V4 photo
- [ ] Real capture clip
- [ ] 60-minute soak result (not run yet)
- [ ] Benchmark table and downloadable SigMF fixtures (not published yet)

Thanks to **SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb/dump1090**, **SoapySDR** and **Hamlib**.
