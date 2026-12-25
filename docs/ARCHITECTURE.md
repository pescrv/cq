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
| **`cq-protocol`** | `MIT OR Apache-2.0` | Anti-corruption layer: binary frames (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`), ~35 SDRStudio Bridge RPC structs, Thin-Stream remote framing (80–300 KB/s), `rigctl` TCP (:4532), and 12 curated MCP tool schemas (~4 KB response cap, async `JobId`). |
| **`cq-dsp`** | `AGPL-3.0-or-later` | Zero-alloc hot-path SIMD DSP (`rustfft` + `pulp`): 64B-aligned `IqBlock` pool, `rtrb` SPSC ring buffers with discontinuity tracking, half-band ×2 decimation cascade, Farrow fractional resampler with PI clock-drift loop (compensates ±50 ppm RTL-SDR drift vs 48 kHz audio), demodulators (WFM+RDS, NFM+CTCSS+squelch+burst reject, AM/SAM, SSB, CW, RAW), Wiener DNR, Auto-ID, and TX modulators (CW/FM/SSB/SigMF). |
| **`cq-hw`** | `AGPL-3.0-or-later` | `SdrBackend` trait, `SimDevice`, `SigMfSource`/`SigMfSink`, `RtlTcpSource`, `SpyServerSource`, `TxSafetyInterlock`. Feature-gated Tier 1 static C drivers (`hw-rtlsdr-c` for `rtl-sdr-blog`/V4, `hw-hackrf`, `hw-airspy`, `hw-airspyhf`), pure-Rust PlutoSDR TCP `iiod` + embedded AD9361 FIR coefficients (~200 LOC, zero `libiio`/`libxml2`), and Tier 2 runtime `dlopen` of `libSoapySDR` C API (`hw-soapy-dlopen`). Single vendored `libusb-1.0` (~150 KB). |
| **`cq-decoders`** | `AGPL-3.0-or-later` | Clean-room Rust decoders under declarative `DecoderSpec` registry: streaming (`adsb`, `ais`, `aprs`+iGate, `acars`, `cw`, `pocsag`, `noaa-apt`, `meteor-lrpt`; plus **Experimental** Wave 5 decoders `dmr`, `lora`, `vor` — synthetic RF tests only, pending `B-03`) and UTC-windowed (`ft8`, `ft4`). Verified against golden oracle (`0.0 dB` regression gate). |
| **`cq-engine`** | `AGPL-3.0-or-later` | Tokio control plane + dedicated OS DSP threads (zero Tokio/mutex/malloc in sample loop). `DeviceArbiter` (`HardwareLease` P0–P4 + shared `VfoSlice` + multi-dongle roles), SGP4 + TLE cache + sub-Hz Doppler, SigMF v1.0.0 streaming + pre-trigger Instant Replay (15–60 s), WAV/OGG-Opus (`libopus` static, zero `ffmpeg`), PNG (zero PIL), SQLite/JSONL event log, `TxPipeline`. |
| **`cq-sentinel`** | `AGPL-3.0-or-later` | Single native binary entrypoint (`clap`): `doctor`, `spectrum`, `tune`, `scan`, `decode`, `sat`, `record`, `watch`, `mcp` (stdio + HTTP, auto-attaches via `$XDG_RUNTIME_DIR/cq-sentinel/session.json`), and `serve`. |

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
- `cq-sentinel serve` runs next to the physical SDR (Bazzite / Raspberry Pi / shack PC) and streams **Thin-Stream** by default (**80–300 KB/s**: FFT lines + Opus/PCM audio + JSON events + progressive `SIMG` satellite imagery).
- Raw narrow/wideband IQ streaming is strictly opt-in for LAN.

---

## 5. Minimum Dependency Budget (Zero Parallel Software)

- **No** `ffmpeg`, `satdump`, `python`, `node`, `podman`, `sdrpp`, `FFTW`, `VOLK`, `OpenSSL`, `OpenGL`, `GLFW`, `ImGui`, `libiio`, `libxml2`.
- **Static C vendored (only what cannot be replaced cleanly without losing RF/audio fidelity)**:
  1. `libusb-1.0` (~150 KB)
  2. `rtl-sdr-blog` (~4k LOC), `libhackrf`, `libairspy`, `libairspyhf`
  3. `libopus` (BSD-3-Clause, ~300 KB)
- **Pure Rust core**: `rustfft`, `pulp`, `rtrb`, `sgp4`, `png`, `ogg`, `tokio`, `tungstenite`, `ureq`/`rustls`, `clap`, `serde`, `libloading` (optional `SoapySDR`).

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
