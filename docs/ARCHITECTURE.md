# CQ V2 — Technical Architecture

> Unified 6-crate Rust workspace delivering **CQ Sentinel** (`cq-sentinel`, single ~15 MB native binary) and the drop-in backend for **CQ Studio** (Tauri v2 + React 19).

---

## 1. Core Architectural Principle: Daemon + Thin Clients

Modeled on `mpv` / `dockerd`:
- `cq-sentinel` runs **ephemerally** for one-shot CLI commands (`doctor`, `spectrum`, `tune`, `decode`, `record`) or **persistently** for `watch` and `serve`.
- **CQ Studio** never embeds the DSP engine inside the webview/GUI lifecycle: if the UI window closes or crashes, active SigMF recordings, Meteor satellite passes, and MCP jobs keep running uninterrupted.
- CLI, MCP, and CQ Studio speak to the engine either in-process or over WebSocket (`cq-protocol`), sharing one `DeviceArbiter`.

---

## 2. Crate Layout (6 Crates)

| Crate | License | Responsibility |
| :--- | :--- | :--- |
| **`cq-protocol`** | `MIT OR Apache-2.0` | Anti-corruption layer: binary frames (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`), SDRStudio Bridge RPC structs, Thin-Stream remote framing (80–300 KB/s), `rigctl` command parsing (:4532), and the curated MCP tool schemas (~4 KB response cap, async `JobId`). |
| **`cq-dsp`** | `AGPL-3.0-or-later` | DSP primitives (`rustfft` + `pulp` SIMD): 64B-aligned `IqBlock` pool, `rtrb` SPSC ring buffers with discontinuity tracking, half-band ×2 decimation cascade, Farrow fractional resampler with clock-drift loop, demodulators (WFM, NFM+CTCSS+squelch, AM/SAM, SSB, CW, RAW), noise reduction, Auto-ID, and TX modulators. |
| **`cq-hw`** | `AGPL-3.0-or-later` | `SdrBackend` trait, `SimDevice`, `SigMF` source/sink, `rtl_tcp`, SpyServer and PlutoSDR (`iiod` over TCP, embedded AD9361 FIR profiles) clients in Rust, `TxSafetyInterlock`. Native USB RTL-SDR through `rtlsdr-nusb` (`hw-rtlsdr`, on by default in `cq-sentinel`). Optional FFI to system C libraries for USB radios (`hw-rtlsdr-c`, `hw-hackrf`, `hw-airspy`, `hw-airspyhf`) and a `dlopen` scaffold for `libSoapySDR` (`hw-soapy-dlopen`). Only the RTL-SDR one is reachable from `cq-sentinel`. |
| **`cq-decoders`** | `AGPL-3.0-or-later` | Clean-room Rust decoders under declarative `DecoderSpec` registry: streaming (`adsb`, `ais`, `aprs`+iGate, `acars`, `cw`, `pocsag`, `noaa-apt`, `meteor-lrpt`; plus **Experimental** Wave 5 decoders `dmr`, `lora`, `vor` — synthetic RF tests only, pending `B-03`) and UTC-windowed (`ft8`, `ft4`). Verified against golden oracle (`0.0 dB` regression gate). |
| **`cq-engine`** | `AGPL-3.0-or-later` | Control plane and DSP on OS threads (`std::thread`, no async runtime). `DeviceArbiter` (`HardwareLease` P0–P4 + shared `VfoSlice` + multi-dongle roles), SGP4 (`sgp4` crate) + TLE cache + Doppler, SigMF recording + pre-trigger Instant Replay, WAV writer (OGG-Opus is only a stub that returns an error), JSONL event log, `TxPipeline`. |
| **`cq-sentinel`** | `AGPL-3.0-or-later` | Single native binary entrypoint (`clap`): `doctor`, `spectrum`, `tune`, `scan`, `weak`, `decode`, `sat`, `record`, `watch`, `sentinel`, `mcp` (stdio, or HTTP with a token via `--http`; auto-attaches via `$XDG_RUNTIME_DIR/cq-sentinel/session.json`), and `serve`. |

---

## 3. Honest Resource Arbitration (`DeviceArbiter`)

A single RTL-SDR has **one local oscillator (LO)** (~2 MHz usable bandwidth). CQ never pretends a single dongle can watch 1090 MHz and 137.9 MHz simultaneously:

1. **Exclusive `HardwareLease` Priorities**:
   `Tx (4) > SatPass (3) > Ui (2) > Mcp (1) > IdleScan (0)`
   Higher-priority tasks preempt lower-priority leases cleanly with snapshot/restore hooks (and 30 s warning for scheduled satellite passes).
2. **Free Shared `VfoSlice`**:
   Multiple consumers (e.g., 8 parallel 2m FM repeaters `R0–R7`, or UI + APRS decoder) attach simultaneously **zero-retune** whenever `|freq - center_freq| + bw/2 <= 0.42 * sample_rate`.
3. **Multi-Dongle Roles**:
   Devices can be pinned as `Sentinel`, `Interactive`, or `Shared`.

---

## 4. Locality of DSP & Thin-Stream

2.4 MSPS raw IQ is ~38 Mbps continuous — sending it over WAN/Tailscale causes bufferbloat and dropouts.
- **Principle**: *"Compute where the antenna is."*
- `cq-sentinel serve` runs next to the physical SDR (Bazzite / Raspberry Pi / shack PC) and streams **Thin-Stream** by default (**80–300 KB/s**: FFT lines + PCM audio + JSON events + progressive `SIMG` satellite imagery).
- Raw narrow/wideband IQ streaming is strictly opt-in for LAN.

---

## 5. Minimum Dependency Budget (Zero Parallel Software)

- **No** `ffmpeg`, `satdump`, `python`, `node`, `podman`, `sdrpp`, `FFTW`, `VOLK`, `OpenSSL`, `OpenGL`, `GLFW`, `ImGui`, `libiio`, `libxml2`.
- **Direct third-party crates** (`Cargo.lock` is the full list):

| Use | Crates |
| :--- | :--- |
| DSP and buffers | `rustfft`, `pulp`, `rtrb`, `num-complex` |
| RTL-SDR over USB | `rtlsdr-nusb` (on `nusb`) |
| Orbits | `sgp4` |
| Serialization and config | `serde`, `serde_json`, `toml` |
| CLI, errors, logs, signals | `clap`, `thiserror`, `tracing`, `tracing-subscriber`, `signal-hook` |

- **Written in this repository** instead of taken from a crate: the decoders and their error correction, the WebSocket server (`cq-sentinel/src/ws.rs`), PNG output (uncompressed greyscale), WAV and SigMF files.
- **C libraries, not vendored and not in the default build:** `cargo` features link the installed `librtlsdr`, `libhackrf`, `libairspy` or `libairspyhf`, plus `libusb-1.0`. `CQ_<DRIVER>_STATIC=1` links them statically. `libSoapySDR` would be loaded at run time.
- **External programs at run time:** `curl`, used by `serve` to fetch orbital elements; `rtl_tcp`, only for `rtl_tcp://` devices.
- **Not implemented:** OGG-Opus (no `libopus`), SQLite, TLS for MCP over HTTP.

---

## 6. TX Safety & MCP Prompt-Injection Defense

Legacy `SDRStudio` (`studio_tx/src/main.cpp`) allowed 144–148 MHz and 7.0–7.3 MHz, which exceeds legal amateur bands in Spain (`ITU-R1`: 144–146 MHz and 7.0–7.2 MHz).

In CQ V2:
1. **`cq-hw::TxSafetyInterlock`** enforces mandatory regional ITU allocations (`ItuR1Es`, `ItuR2Us`, `ItuR3Jp`), Time-Out Timer (TOT), and a **500 ms dead-man's switch** at the lowest hardware layer.
2. **`cq-sentinel mcp`** is strictly **RX-only + Loopback-TX by default**. Real RF transmission cannot be triggered by an LLM or untrusted decoded RF payload (APRS/POCSAG/ACARS).

---

## 7. Curated MCP Surface (~12 Tools)

Designed for zero-config (`["cq-sentinel", "mcp"]`), async jobs (no stdio timeouts), and tight token budgets (~4 KB cap):

1. `rf_status_and_hardware` — devices, leases, Blog V4/USB health, ITU region.
2. `rf_survey_band` — range sweep, noise floor, top-K peaks, bandplan labels, deterministic Auto-ID.
3. `rf_identify_signal` — OBW, PAPR, CTCSS/RDS, Auto-ID, candidate decoders.
4. `rf_decode` — auto-tunes standard protocol frequency if omitted; returns deduplicated tables (≤4 KB).
5. `rf_listen` — squelched demod to WAV/OGG clip path + SNR/CTCSS/RDS metrics.
6. `rf_satellite` — SGP4 predictions or async Doppler capture (`job_id`).
7. `rf_job_status` / `rf_job_cancel` — control ops >5 s without blocking stdio.
8. `rf_tune` / `rf_vfo` / `rf_record_replay` / `rf_sentinel` / `rf_panel` (`ui://cq-studio/panel`).
9. `rf_tx_loopback` — loopback/SigMF only.

---

## 8. SatDump Transition Policy

- `cq-sentinel` has **zero dependency** on SatDump: NOAA APT lands natively in Rust, and **Meteor-M2 LRPT** lands natively in Phase 4 (validated ≥95% CADUs vs SatDump across ≥5 real passes, streaming progressive `SIMG` frames to CQ Studio).
- For niche L-band satellites (GOES, Inmarsat, HRPT, Orbcomm), CQ Studio may optionally coordinate an external SatDump install cleanly through `DeviceArbiter` (no `kill -9`).
