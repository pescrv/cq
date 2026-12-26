# Hardware Support Matrix

CQ publishes an **honest hardware matrix**. A device is never listed as *supported* or *tested* until it has passed repeatable verification on physical hardware.

---

## Current Matrix (`89fced2`)

**Without `--device`, `cq-sentinel` (including `serve`) uses the simulator.** Example:

```bash
cq-sentinel serve --device rtl_tcp://127.0.0.1:1234 --freq 100000000
```

| Device / Source | State | `--device` | Evidence |
| :--- | :--- | :--- | :--- |
| Simulator | **Works** | `sim` (default) | Local tests |
| RTL-SDR Blog V4 via `rtl_tcp` | **Works** for spectrum, scan, record, ADS-B | `rtl_tcp://host:port` | [HIL report](../qa/BAZZITE_HIL_QA_REPORT.md) |
| SigMF v1.0.0 files | **Partial** | `sigmf://path` | Local round-trip tests |
| ADALM-Pluto | **Partial** | `pluto://host:port` | Mock `iiod` server only |
| SpyServer | **Partial** | `spyserver://host:port` | Mock server only |
| RTL-SDR native USB (`hw-rtlsdr-c`) | **Not yet** | none | Not reachable from `cq-sentinel` (audit A11) |
| HackRF One, Airspy R2/Mini/HF+ | **Not yet** | none | Feature-gated scaffolding in `cq-hw` (compile only) |
| LimeSDR, BladeRF, USRP, SDRplay | **Not yet** | none | Planned via runtime `libSoapySDR`; untested |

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

- Native USB capture and the C drivers (HackRF, Airspy, SoapySDR) from `cq-sentinel`.
- 60-minute `2.048 MSPS` soak; physical PlutoSDR or SpyServer tests; HIL CI runner.
- Keeping up with `rtl_tcp` in `serve` (the waterfall lags).
- Published comparisons against reference tools.
- `doctor --fix` changing system files (it prints a dry-run plan).
- Meteor-M2 LRPT on real passes ([RFC 0001](../rfcs/0001-meteor-m2-lrpt.md)).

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
