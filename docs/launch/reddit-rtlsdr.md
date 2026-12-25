# Draft: r/RTLSDR & r/SDR Launch Post

**Title:** CQ (`cq-sentinel`): a ~15 MB single-binary Rust SDR engine + CLI built to stop chaining sdrpp, ffmpeg, satdump, and Python on a Pi

---

I got tired of wiring together `sdrpp` + `ffmpeg` + `satdump` + `direwolf` + ad-hoc Python scripts just to run a headless RTL-SDR Blog V4 on a Raspberry Pi without dropping samples.

So I started **CQ** (`github.com/pescrv/cq`, AGPL-3.0-or-later, `cq-protocol` MIT/Apache-2.0):

- **Single binary (`cq-sentinel`)**: ~15 MB, 0 external runtime deps on Linux/macOS/Windows.
- **Built for Blog V4 stability**: links `rtl-sdr-blog` behind an `SdrBackend` trait (so future pure-Rust USB remains possible) with a lock-free IQ ring buffer and `DeviceArbiter` lease model.
- **Headless-first**: `cq-sentinel doctor --fix` for `udev`/blacklist/driver checks, JSON/NDJSON CLI, `watch`, and a deterministic RX-only RPC/MCP interface in the lineage of `rigctld` / Hamlib.
- **Optional desktop UI (`CQ Studio`)**: Tauri v2 + React 19 talking to the exact same single-hash `cq-sentinel` sidecar.

### Proof (insert real captures before posting)
- [ ] Real antenna & Blog V4 photo from `EA4JGC` (`IM99UF`)
- [ ] 60-minute soak @ `2.4 MSPS`: `0 dropped blocks`, RSS, CPU%
- [ ] Reproducible `benchmarks/` table vs `WSJT-X` (`jt9`), `Dire Wolf` (WA8LMF TNC Test CD), `readsb`/`dump1090`, and `SatDump`
- [ ] Downloadable SigMF IQ fixture links

### What does NOT work yet
*(Link directly to the honest hardware support matrix in `cqradio.dev` / `README.md` before posting — untested SDRs clearly flagged.)*

### Huge thanks to the upstream tools we stand on
None of this would exist without the decades of work behind **SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb/dump1090**, **SoapySDR**, and **Hamlib**. CQ does not try to replace any of them—it's just another open-source tool aimed at the headless single-binary workflow.

Links: `https://cqradio.dev` · `https://github.com/pescrv/cq`
