# Draft: r/amateurradio Launch Post

**Title:** Open-source single-binary SDR engine (`cq-sentinel`) for headless Pi monitoring, parallel 2m repeaters, APRS RX-only iGate, and ADIF logging

---

Hi all,

I built **CQ** (`github.com/pescrv/cq`, AGPL-3.0-or-later) to run a clean, low-footprint headless receive station on a Raspberry Pi / Linux box using an RTL-SDR Blog V4, without juggling five separate daemons and shell scripts.

What it focuses on for amateur radio:
- **Multi-VFO RX**: monitor multiple 2m FM repeaters in parallel (e.g., 8× parallel channels within a single capture bandwidth) — tested on real EA repeaters like `ED5YAQ` R7 (`145.775 MHz`).
- **APRS RX-only** (1200 AFSK) and **FT8** decoding benchmarked directly against `Dire Wolf` and `WSJT-X` (`jt9`) using reproducible SigMF fixtures.
- **ADIF export** out of the box (verified with real QSOs from `IM99UF`).
- **Bandplan files** in plain TOML (`bandplans/`): strict IARU Region 1 / Spain CNAF (`7.0–7.2 MHz`, `144–146 MHz`), EU, US FCC Part 97 (`7.0–7.3 MHz`, `144–148 MHz`), and Japan MIC. Non-coder hams can submit repeater updates and bandplan fixes via GitHub Issue templates with zero Git/Rust required.
- **Deterministic RX-only control** (`cq-sentinel` CLI + JSON/NDJSON + RX-only RPC/MCP in the tradition of `rigctld` / Hamlib).

*(Insert real `EA4JGC` waterfall capture, 60-min soak result, and `benchmarks/` link before posting.)*

Big thanks to the upstream projects that set the bar for all of us: **WSJT-X**, **Dire Wolf**, **SDR++**, **SatDump**, **rtl-sdr-blog**, **SoapySDR**, **readsb/dump1090**, and **Hamlib**.

Honest note: core DSP, decoders, CLI, and local control are 100% free, open source, account-free, and zero-telemetry. Feedback on bandplans, untested radios, and real-world edge cases is very welcome.

73 de EA4JGC (`IM99UF`)
