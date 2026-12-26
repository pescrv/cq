# Drafts: `mastodon.radio` & X Threads

> **Draft, not publishable.** Corrected to the state at `89fced2` ([audit](../qa/WAVE_1_31_AUDIT.md)). Do not publish until the repo is public and real clips exist. Anything listed as planned is not implemented.

---

## `mastodon.radio` Post

CQ is an early Rust SDR engine (`cq-sentinel`) for the RTL-SDR Blog V4 via `rtl_tcp`, with an optional web UI. Spectrum, scan, IQ recording and ADS-B work; a lot is still unfinished. AGPL-3.0-or-later (`cq-protocol` MIT/Apache-2.0).

`https://github.com/pescrv/cq`

#amateurradio #hamradio #sdr #rtlsdr #rustlang

---

## X / Short Thread

1/ I'm building **CQ**, a single Rust binary to replace my chain of SDR scripts on a Raspberry Pi. Early stage.

2/ Today:
- Works: `spectrum`, `scan`, `record` on real hardware via `rtl_tcp`; ADS-B decoding from a real capture.
- Partial: APRS (55/100 on Dire Wolf `gen_packets` rising-noise audio), FT8 (WSJT-X `ft8sim`: 10/10 at -15 dB, 2/10 at -18 dB); waterfall in CQ Studio.
- Not yet: live audio and decoders in `serve`, MCP on real hardware, `watch`, native USB, soak test, signed releases.

3/ Planned: audio and decoders in the daemon, native USB, a 60-minute zero-drop soak, published comparisons with `jt9`, Dire Wolf, `readsb` and SatDump.

4/ Thanks to **SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb**, **SoapySDR** and **Hamlib**.
https://github.com/pescrv/cq
