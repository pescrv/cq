# Draft: r/amateurradio Launch Post

> **Draft, not publishable.** Corrected to the state at `89fced2` ([audit](../qa/WAVE_1_31_AUDIT.md)). Do not publish until the repo is public and real clips exist. Anything listed as planned is not implemented.

**Title:** CQ: an early open-source Rust SDR engine for headless Pi / Linux receive stations

---

Hi all,

I'm building **CQ** (`github.com/pescrv/cq`, AGPL-3.0-or-later) to run a small receive station with an RTL-SDR Blog V4 without juggling several daemons. It is not finished.

- Works: `spectrum`, `scan`, `record` on real hardware via `rtl_tcp`; ADS-B decoding from a real capture.
- Partial: APRS (55/100 on Dire Wolf `gen_packets` rising-noise audio), FT8 (WSJT-X `ft8sim`: 10/10 at -15 dB, 2/10 at -18 dB); waterfall in CQ Studio.
- Not yet: live audio and decoders in `serve`, MCP on real hardware, `watch`, native USB, soak test, signed releases.

Planned: multi-VFO monitoring of 2m repeaters from the CLI, APRS RX-only iGate, ADIF export. Bandplans for IARU R1 Spain, EU, US and Japan are plain TOML in `bandplans/`; corrections are welcome as GitHub issues.

*(Insert a real `EA4JGC` waterfall capture before posting.)*

Thanks to **WSJT-X**, **Dire Wolf**, **SDR++**, **SatDump**, **rtl-sdr-blog**, **SoapySDR**, **readsb/dump1090** and **Hamlib**.

73 de EA4JGC (`IM99UF`)
