# Hardware Support Matrix

CQ publishes an **honest hardware matrix**. A device is never listed as *supported* or *tested* until it has passed repeatable verification on physical hardware.

---

## Status Definitions

| Status | Meaning |
| :--- | :--- |
| **Tested (CI)** | Exercised automatically on every pull request in Tier 1 CI. |
| **Tested (CI / Loopback)** | Verified in CI using synthetic loopback or round-trip tests; physical hardware verification still pending. |
| **Scaffolding Ready** | Trait/feature boundary and packaging rules exist; real-hardware soak test pending. |
| **In Progress** | Active development for the current milestone; not yet release-verified. |
| **Planned** | Designed in [`docs/ARCHITECTURE.md`](../ARCHITECTURE.md) with an assigned driver tier; no runtime driver yet. |
| **Untested** | No maintainer hardware available yet. Accessible via optional `dlopen` backend; community testers welcome. |

---

## Current Matrix (Waves 1–3)

| Device / Source | Status in V2 | Driver Strategy | Target Tier | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Synthetic `SimDevice` | **Tested (CI)** | Pure Rust (`cq-hw`) | Built-in | Generates calibrated IQ blocks for `doctor`, DSP unit tests, and CI. |
| `rtl_tcp` & `SigMF` v1.0.0 files | **Tested (CI / Loopback)** | Pure Rust (`cq-hw`) | Built-in | Verified with synthetic loopback and round-trip CI tests; live remote hardware soak pending (`B-03`). |
| **RTL-SDR Blog V4** (R828D + HF) | **Scaffolding Ready** | Static `rtl-sdr-blog` + `libusb-1.0` (`hw-rtlsdr-c`) | Tier 1 | udev & DVB blacklist rules shipped in `packaging/linux/`. Live 60-min `2.048 MSPS` soak gate is pending physical HIL (`B-03`). |
| **ADALM-Pluto (PlutoSDR)** | **In Progress** | Pure Rust TCP `iiod` + embedded AD9361 FIR | Tier 1 | Being implemented in `W3-1`; zero `libiio` / `libxml2` dependency. Physical HIL pending (`B-03`). |
| **SpyServer** (network source) | **In Progress** | Pure Rust TCP (`cq-hw`) | Built-in | Being implemented in `W3-1`; physical HIL pending (`B-03`). |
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

- **Physical RTL-SDR Blog V4 soak & live USB capture (`B-03`):** `hw-rtlsdr-c` scaffolding and synthetic `SimDevice` / `rtl_tcp` / `SigMF v1.0.0` loopback tests pass in CI, but live 60-minute `2.048 MSPS` physical hardware soak testing is still pending HIL.
- **Physical `PlutoSDR iiod` and `SpyServer` verification:** Active implementation is underway (`W3-1`); no physical hardware verification yet.
- **Automated `cq-sentinel doctor --fix` remediation:** Scheduled after bootstrap.
- **Meteor-M2 LRPT live decoding:** Design tracked in [`docs/rfcs/0001-meteor-m2-lrpt.md`](../rfcs/0001-meteor-m2-lrpt.md); native decoding and real-pass verification remain pending Phase 4.
- **Hardware-in-the-loop (HIL) nightly CI runner with physical Blog V4:** Pending runner provisioning (`B-03`).

---

## Related Engineering Docs

- [`docs/architecture/lockfree-ring-buffer.md`](../architecture/lockfree-ring-buffer.md) — Dual-ring `rtrb` SPSC pool & zero-allocation CI gate.
- [`docs/architecture/device-arbiter-leases.md`](../architecture/device-arbiter-leases.md) — Single-LO `HardwareLease` priorities & shared `VfoSlice` math.
- [`benchmarks/COMPARE_REFERENCES.md`](../../benchmarks/COMPARE_REFERENCES.md) — Reference comparison harness and methodology.
- [`docs/studio/SIDECAR_INTEGRATION.md`](../studio/SIDECAR_INTEGRATION.md) — Wiring CQ Studio (Tauri v2) to `cq-sentinel serve`.
- [`docs/rfcs/0001-meteor-m2-lrpt.md`](../rfcs/0001-meteor-m2-lrpt.md) — RFC for Meteor-M2 LRPT decoding pipeline.

---

## Contributing Hardware Reports (No Git or Rust Required)

If you own any Tier 1 or Tier 2 SDR, you can help move a row from **Untested** to verified without writing code:

1. Run `cq-sentinel doctor --json`.
2. Open a **Hardware Bug** or **Hardware Report** issue using the YAML template on `github.com/pescrv/cq`.
3. Include OS/arch, dongle revision (e.g., Blog V4 vs V3), `lsusb` output (Linux/RPi), and your `doctor --json` payload.

All hardware reports bypass the code-PR vouch requirement (see [`docs/OSS_STRATEGY.md`](../OSS_STRATEGY.md)).
