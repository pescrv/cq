# Quickstart: RTL-SDR Blog V4

This guide prepares a host for the **RTL-SDR Blog V4** (R828D tuner + integrated HF upconverter) and runs `cq-sentinel doctor --json` to verify host readiness and engine self-tests.

> **Current release note (Wave 10 — `origin/main` `403afa7`, `208` workspace tests):** `cq-sentinel` ships `doctor [--json] [--fix]`, `spectrum`, `tune`, `scan`, `decode`, `record`, `sat`, `watch`, RX-only `mcp` (stdio JSON-RPC 2.0, async `JobId`, ~4 KB cap, `session.json`), and `serve` (pure-Rust RFC 6455 Bridge WebSocket emitting `SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG` frames with exhaustive `41/41` `BridgeRpcCall` dispatch + `rigctl` TCP `:4532`). Wave 10 adds the embedded ITU bandplan registry and `TxPipeline` loopback modulators (`cq-engine`), plus deterministic `cq_dsp::auto_id` wiring into MCP `rf_identify_signal` / `rf_survey_band` and CLI `spectrum --json` / `scan --json`. Note that `doctor --fix` currently emits a non-destructive dry-run remediation plan without modifying system files, and live `rtl-sdr-blog` capture (`hw-rtlsdr-c`) remains pending physical HIL (`B-03`).

---

## Why Blog V4 Needs Special Handling

The RTL-SDR Blog V4 uses an **R828D** tuner and built-in upconverter for HF reception. Older system packages of `librtlsdr` (Osmocom) do not include the V4 R828D initialization sequences or HF bias-tee/upconverter switching.

`cq-sentinel` isolates `rtl-sdr-blog` behind the `hw-rtlsdr-c` Cargo feature (static linking when enabled; physical HIL soak pending `B-03`) so there is no `LD_PRELOAD` workaround and no conflict with outdated system `librtlsdr` packages.

---

## Linux (Debian / Ubuntu / Fedora / Arch)

### 1. Install udev rules for non-root USB access

Copy [`packaging/linux/60-cq-sdr.rules`](../../packaging/linux/60-cq-sdr.rules) so regular users can open the USB dongle without `sudo`:

```bash
sudo install -m 0644 packaging/linux/60-cq-sdr.rules /etc/udev/rules.d/60-cq-sdr.rules
sudo udevadm control --reload-rules
sudo udevadm trigger
```

The rule grants `MODE:="0666"` and `TAG+="uaccess"` for RTL-SDR (`0bda:2832`, `0bda:2838`), HackRF (`1d50:604b`, `1d50:6089`, `1d50:cc15`), Airspy (`1d50:60a1`, `03eb:800c`), and ADALM-Pluto (`0456:b673`).

Unplug and replug the dongle after reloading rules.

### 2. Blacklist conflicting kernel DVB drivers

Linux ships DVB-T television drivers (`dvb_usb_rtl28xxu`, `rtl2832`, `rtl2832_sdr`) that automatically claim RTL2832U USB dongles and prevent SDR software from opening them.

Install [`packaging/linux/cq-blacklist-rtl.conf`](../../packaging/linux/cq-blacklist-rtl.conf):

```bash
sudo install -m 0644 packaging/linux/cq-blacklist-rtl.conf /etc/modprobe.d/cq-blacklist-rtl.conf
sudo modprobe -r dvb_usb_rtl28xxu rtl2832_sdr rtl2832 2>/dev/null || true
```

On Debian/Ubuntu, refresh the initramfs if the driver was already embedded at boot:

```bash
sudo update-initramfs -u
```

### 3. Verify the dongle enumerates

```bash
lsusb | grep -i 0bda
```

Expected USB ID: `0bda:2838` (Realtek RTL2838UHIDIR / Blog V4) or `0bda:2832`.

---

## Raspberry Pi (4 / 5, ARM64)

Follow the Linux steps above, plus two Pi-specific hardware checks:

- **USB power & heat:** The Blog V4 draws steady current during continuous `2.048` / `2.4 MSPS` sampling. Use an official power supply or a powered USB hub, and keep the dongle away from the Pi SoC/Wi-Fi antenna to reduce local RFI.
- **USB 2.0 vs USB 3.0 interference:** USB 3.0 ports and unshielded SSD cables emit broadband noise across VHF/UHF. A short shielded USB extension cable lowers the noise floor measurably.
- **Optional headless service:** A hardened systemd unit is provided at [`packaging/linux/cq-sentinel.service`](../../packaging/linux/cq-sentinel.service) with `NoNewPrivileges=true`, `ProtectSystem=strict`, `ProtectHome=read-only`, and `SupplementaryGroups=plugdev`. Note that `cq-sentinel watch` ships in simulation / state-machine mode until live `hw-rtlsdr-c` HIL is verified under `B-03`.

```bash
# Once /etc/cq/sentinel.toml is configured for your environment:
sudo install -m 0644 packaging/linux/cq-sentinel.service /etc/systemd/system/cq-sentinel.service
sudo systemctl daemon-reload
sudo systemctl enable --now cq-sentinel.service
```

---

## macOS (Apple Silicon & Intel)

macOS does not load a conflicting DVB kernel extension for RTL2832U dongles, so no driver blacklisting or kext installation is needed.

1. Confirm the dongle appears in USB enumeration:

```bash
system_profiler SPUSBDataType | grep -i -A 6 "RTL"
```

2. When building from source, ensure Xcode Command Line Tools are installed:

```bash
xcode-select --install
```

3. For release builds (`v0.4`), `cq-sentinel` and **CQ Studio** target Developer ID signing and notarization via Apple `notarytool` (see [`ROADMAP.md`](../../ROADMAP.md)).

---

## Windows (WinUSB via Zadig)

On Windows, user-space `libusb-1.0` requires the **WinUSB** driver bound to the RTL2832U **bulk interface** — never the composite parent device.

1. Plug in the RTL-SDR Blog V4 directly (avoid passive hubs).
2. Download and run **Zadig** (`zadig.akeo.ie`) as Administrator.
3. Open **Options → List All Devices**.
4. Select **`Bulk-In, Interface (Interface 0)`** with USB ID **`0BDA 2838`**.
   - **Warning:** Do *not* select `Composite Parent` or `Interface 1` (IR receiver).
5. Set the target driver box to **`WinUSB`** (not `libusbK` or `libusb0`).
6. Click **Replace Driver** (or **Install Driver**).
7. Replug the dongle if Windows requests a restart of the device stack.

---

## Running `cq-sentinel doctor --json`

Run the diagnostic check from source (or installed binary once released):

```bash
cq-sentinel doctor --json
```

When running from source, build and run it with Cargo:

```bash
cargo run -p cq-sentinel -- doctor --json
```

### Output Schema & Checks

`cq-sentinel doctor --json` emits a deterministic `DoctorReport` JSON object:

| Field | Type | Meaning |
| :--- | :--- | :--- |
| `version` | `string` | `cq-sentinel` crate version |
| `os` | `string` | Target OS (`linux`, `macos`, `windows`, ...) |
| `arch` | `string` | CPU architecture (`x86_64`, `aarch64`, ...) |
| `healthy` | `bool` | `true` if no check returned `fail` |
| `checks[]` | `array` | Ordered list of `{ id, status, summary, remediation }` entries |

Current checks executed by `cq-sentinel doctor`:

- `host` (`info`): OS and CPU architecture.
- `linux_udev_rules` (`pass` / `warn`, Linux only): checks `/etc/udev/rules.d` and `/lib/udev/rules.d` for SDR/RTL rules (`60-cq-sdr.rules`).
- `linux_dvb_blacklist` (`pass` / `warn` / `info`, Linux only): inspects `/proc/modules` for active `dvb_usb_rtl28xxu` or `rtl2832` modules.
- `os_usb_notes` (`info`, non-Linux): notes that automated udev/DVB checks are skipped on macOS/Windows.
- `engine_selftest` (`pass` / `fail`): runs `SimDevice` + `IqRing` + `DeviceArbiter` lease acquisition/release, verifies `dropped_blocks == 0`, checks `TxSafetyInterlock` blocks out-of-band `146.500 MHz` under `ItuR1Es`, and confirms the `DecoderRegistry` loads.
- `fix_plan_<check_id>` / `doctor_fix_plan` (`info` / `pass`, only with `--fix`): emits a non-destructive dry-run remediation plan listing manual commands; no system files are modified automatically.

Exit codes: `0` when `healthy == true`, non-zero on failure.

### Reporting Hardware Issues

If a check warns or fails on your setup, attach the output of `cq-sentinel doctor --json` along with `lsusb` (Linux/RPi) or OS version to the **Hardware Bug** issue template on `github.com/pescrv/cq`.

---

## Related Engineering Docs

- [`remote-pi-thin-stream.md`](remote-pi-thin-stream.md) — All-in-One Desktop vs Split Headless Raspberry Pi/Bazzite Thin-Stream topologies.
- [`docs/architecture/lockfree-ring-buffer.md`](../architecture/lockfree-ring-buffer.md) — Zero-allocation IQ pool & discontinuity tracking used in `doctor`.
- [`docs/architecture/device-arbiter-leases.md`](../architecture/device-arbiter-leases.md) — Single-LO `HardwareLease` and `VfoSlice` ownership rules.
- [`benchmarks/COMPARE_REFERENCES.md`](../../benchmarks/COMPARE_REFERENCES.md) — Reference comparison methodology and CI gates.
