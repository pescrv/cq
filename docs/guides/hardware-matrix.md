# Hardware Support Matrix

CQ publishes an **honest hardware matrix**. A device is never listed as *supported* or *tested* until it has passed repeatable verification on physical hardware.

---

## Status Definitions

| Status | Meaning |
| :--- | :--- |
| **Tested (CI)** | Exercised automatically on every pull request in Tier 1 CI. |
| **Scaffolding Ready** | Trait/feature boundary and packaging rules exist; real-hardware soak test pending. |
| **In Progress** | Active development for the current milestone; not yet release-verified. |
| **Planned** | Designed in [`docs/ARCHITECTURE.md`](../ARCHITECTURE.md) with an assigned driver tier; no runtime driver yet. |
| **Untested** | No maintainer hardware available yet. Accessible via optional `dlopen` backend; community testers welcome. |

---

## Current Matrix (Phase 0 Bootstrap)

| Device / Source | Status in V2 | Driver Strategy | Target Tier | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Synthetic `SimDevice` | **Tested (CI)** | Pure Rust (`cq-hw`) | Built-in | Generates calibrated IQ blocks for `doctor`, DSP unit tests, and CI. |
| **RTL-SDR Blog V4** (R828D + HF) | **Scaffolding Ready** | Static `rtl-sdr-blog` + `libusb-1.0` (`hw-rtlsdr-c`) | Tier 1 | udev & DVB blacklist rules shipped in `packaging/linux/`. Live 60-min `2.048 MSPS` soak gate is Phase 1 (`v0.1`). |
| `rtl_tcp` / `SigMF` v1.0.0 files | **In Progress** | Pure Rust (`cq-hw`) | Built-in | File replay and remote TCP source planned for Phase 1. |
| **ADALM-Pluto (PlutoSDR)** | **Planned** | Pure Rust TCP `iiod` + embedded AD9361 FIR | Tier 1 | Zero `libiio` / `libxml2` dependency. |
| **Airspy R2 / Mini / HF+** | **Planned** | Static `libairspy` / `libairspyhf` | Tier 1 | Feature-gated C driver behind `SdrBackend`. |
| **HackRF One** | **Planned** | Static `libhackrf` | Tier 1 | RX/TX hardware; TX gated by `TxSafetyInterlock`. |
| **LimeSDR** | **Untested** | Runtime `dlopen` of `libSoapySDR` (`hw-soapy-dlopen`) | Tier 2 | Testers welcome. |
| **BladeRF** | **Untested** | Runtime `dlopen` of `libSoapySDR` (`hw-soapy-dlopen`) | Tier 2 | Testers welcome. |
| **USRP (Ettus)** | **Untested** | Runtime `dlopen` of `libSoapySDR` (`hw-soapy-dlopen`) | Tier 2 | Testers welcome. |
| **SDRplay (RSP1/1A/DX/etc.)** | **Untested** | Runtime `dlopen` of `libSoapySDR` (`hw-soapy-dlopen`) | Tier 2 | Proprietary SDK is **never** linked or `dlopen`ed directly by CQ. |

---

## Driver Tiers & Legal Boundaries

- **Tier 1 (first-party static C or pure Rust):** Vendored behind Cargo feature flags and the `SdrBackend` trait (`libusb-1.0`, `rtl-sdr-blog`, `libhackrf`, `libairspy`, `libairspyhf`). Pure-Rust PlutoSDR avoids `libiio` and `libxml2`.
- **Tier 2 (`hw-soapy-dlopen`):** Loads an already-installed system `libSoapySDR` (`BSL-1.0`) at runtime using `libloading`. CQ never bundles, links, or directly `dlopen`s proprietary vendor SDKs (such as SDRplay's API).
- **Future optionality:** Because `rtl-sdr-blog` is isolated behind `SdrBackend` and `hw-rtlsdr-c`, a future pure-Rust USB stack (`nusb` + clean-room R828D) can be added without changing callers.

---

## Single-LO Constraint (`DeviceArbiter`)

A single RTL-SDR has **one local oscillator (LO)** with roughly **2 MHz** usable instantaneous bandwidth. CQ never claims a single dongle can monitor 1090 MHz (ADS-B) and 137.9 MHz (weather satellite) simultaneously.

- **Free shared `VfoSlice`:** Multiple consumers (e.g., 8 parallel 2m FM repeaters, or UI + APRS) share one dongle with zero retuning whenever `|freq - center_freq| + bw/2 <= 0.42 * sample_rate`.
- **Exclusive `HardwareLease` priorities:** `Tx (4) > SatPass (3) > Ui (2) > Mcp (1) > IdleScan (0)`.
- **Multi-dongle roles:** Pin separate dongles as `Sentinel`, `Interactive`, or `Shared`.

---

## What Does NOT Work Yet

- Live RF capture from physical SDRs (`hw-rtlsdr-c` integration is Phase 1).
- Automated `cq-sentinel doctor --fix` remediation (Phase 1).
- `spectrum`, `tune`, `scan`, `watch` CLI subcommands (Phase 1).
- `decode`, `record`, `mcp`, `serve` CLI subcommands (Phase 2).
- Native NOAA APT and Meteor-M2 LRPT decoding (Phase 4).
- Hardware-in-the-loop (HIL) nightly CI runner with physical Blog V4 (planned alongside Phase 1–4).

---

## Contributing Hardware Reports (No Git or Rust Required)

If you own any Tier 1 or Tier 2 SDR, you can help move a row from **Untested** to verified without writing code:

1. Run `cq-sentinel doctor --json`.
2. Open a **Hardware Bug** or **Hardware Report** issue using the YAML template on `github.com/pescrv/cq`.
3. Include OS/arch, dongle revision (e.g., Blog V4 vs V3), `lsusb` output (Linux/RPi), and your `doctor --json` payload.

All hardware reports bypass the code-PR vouch requirement (see [`docs/OSS_STRATEGY.md`](../OSS_STRATEGY.md)).
