# Hardware Support Matrix

CQ publishes an **honest hardware matrix**. A device is never listed as *supported* or *tested* until it has passed repeatable verification on physical hardware.

---

## Current Matrix (2026-12-27)

Without `--device`, commands use a plugged-in RTL-SDR (`CQ_AUTODETECT=0` turns that off). With none, `spectrum`, `scan`, `tune`, `record` and `decode` use the **simulator** and say so in their output, while `serve` and `watch` stop with an error. Example:

```bash
cq-sentinel serve --device rtl_tcp://127.0.0.1:1234 --freq 100000000
```

| Device / Source | State | `--device` | Evidence |
| :--- | :--- | :--- | :--- |
| RTL-SDR Blog V4 via `rtl_tcp` | **Tested on hardware**: spectrum, scan, record, `serve`, ADS-B | `rtl_tcp://host:port` | Bazzite host; `rtl_tcp` reports an R820T tuner. ADS-B received on air, 4.5 h `serve` soak at 2.048 MSPS with 0 dropped blocks. Scope per signal in [RF verification](../RF_VERIFICATION.md) |
| Simulator | **Works** | `sim` | Local tests; output labelled as simulated |
| SigMF v1.0.0 files | **Works** with files | `sigmf://path` | Local tests and off-air replays |
| ADALM-Pluto | **Partial** | `pluto://host:port` | Mock `iiod` server only |
| SpyServer | **Partial** | `spyserver://host:port` | Mock server only |
| RTL-SDR native USB (`hw-rtlsdr`, default) | **Partly checked** | `rtlsdr://[index]` | Rust driver `rtlsdr-nusb`, detected automatically; `hw-rtlsdr-c` selects `librtlsdr`. On a Blog V4 Lite (2026-12-27) the upstream driver opened, recorded and tuned but received nothing on FM; the [V4 Lite patch](../../vendor/rtlsdr-nusb/CQ_CHANGES.md) added afterwards was checked on that dongle the same day: FM stations at 98 MHz (also after retuning from HF) and strong UHF signals at 806 and 942 MHz, at lower levels than `rtl_tcp` for the same gain |
| HackRF One, Airspy R2/Mini/HF+ | **Not yet** | none | Feature-gated code in `cq-hw`, not reachable from `cq-sentinel`, never run on hardware |
| LimeSDR, BladeRF, USRP, SDRplay | **Not yet** | none | Planned via runtime `libSoapySDR`; untested |

Antennas matter as much as the receiver: the 2026-12-27 setup received ADS-B and broadcast FM but nothing from a high Meteor-M pass on 137.9 MHz (cause not verified, antenna suspected).

---

## Driver Tiers & Legal Boundaries

- **Tier 1 (first-party static C or pure Rust):** Vendored behind Cargo feature flags and the `SdrBackend` trait (`libusb-1.0`, `rtl-sdr-blog`, `libhackrf`, `libairspy`, `libairspyhf`). Pure-Rust PlutoSDR avoids `libiio` and `libxml2`.
- **Tier 2 (`hw-soapy-dlopen`):** Loads an already-installed system `libSoapySDR` (`BSL-1.0`) at runtime using `libloading`. CQ never bundles, links, or directly `dlopen`s proprietary vendor SDKs (such as SDRplay's API).
- **Native USB:** the default is the Rust driver `rtlsdr-nusb` (`nusb`); `rtl-sdr-blog` stays optional behind `hw-rtlsdr-c`.

---

## Single-LO Constraint (`DeviceArbiter`)

A single RTL-SDR has **one local oscillator (LO)** with roughly **2 MHz** usable instantaneous bandwidth. CQ never claims a single dongle can monitor 1090 MHz (ADS-B) and 137.9 MHz (weather satellite) simultaneously.

- **Free shared `VfoSlice`:** Multiple consumers (e.g., 8 parallel 2m FM repeaters, or UI + APRS) share one dongle with zero retuning whenever `|freq - center_freq| + bw/2 <= 0.42 * sample_rate`.
- **Exclusive `HardwareLease` priorities:** `Tx (4) > SatPass (3) > Ui (2) > Mcp (1) > IdleScan (0)`.
- **Multi-dongle roles:** Pin separate dongles as `Sentinel`, `Interactive`, or `Shared`.

---

## What Is Not Verified or Does Not Work Yet

- Reception over native `rtlsdr://` on any dongle other than the Blog V4 Lite, and HF and weak-signal UHF on that one; HackRF, Airspy and SoapySDR from `cq-sentinel`.
- Physical PlutoSDR or SpyServer tests; HIL CI runner.
- Recovery from a hung USB device on real hardware. After a USB hub reset on 2026-12-27 `rtl_tcp` kept a dead handle; `serve` now reports that and reconnects (tested with a fake `rtl_tcp` only), but cannot revive `rtl_tcp` itself, which may need a restart.
- Satellite pictures from a live pass (Meteor LRPT decodes off-air recordings, see [RFC 0001](../rfcs/0001-meteor-m2-lrpt.md)).
- AIS, APRS, ACARS and POCSAG on air (no signal above threshold was received).
- Published comparisons against reference tools beyond those in [RF verification](../RF_VERIFICATION.md).
- `doctor --fix` changing system files (it prints a dry-run plan).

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
