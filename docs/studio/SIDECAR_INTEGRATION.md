# CQ Studio Sidecar Integration Guide (`cq-sentinel serve`)

> Drop-in migration guide for wiring the **Tauri v2 + React 19 CQ Studio** desktop application to **`cq-sentinel serve`** as its single native sidecar — replacing legacy `sdrpp --studio-headless` and the Node.js `mcp_sdrstudio` wrapper.
>
> **Companion specs:**
> - [`BRIDGE_PROTOCOL_VECTORS.md`](./BRIDGE_PROTOCOL_VECTORS.md) — Exact binary layouts, verified hex vectors (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`, Thin-Stream), `BridgeRpcCall` JSON examples & dispatch matrix, `rigctl` `:4532` smoke commands, and `session.json` schema.
> - [`tauri-sidecar-capabilities.example.json`](./tauri-sidecar-capabilities.example.json) — Least-privilege Tauri v2 capability template (RX-only, `127.0.0.1` loopback-bound, no network exposure).

---

## Wave 10 Implementation Status (`origin/main` `403afa7`)

| Component | Status on `main` | Verification |
| :--- | :--- | :--- |
| **`cq-sentinel serve`** (RFC 6455 WS `:5259` + `rigctl` TCP `:4532` + `--thin-stream` + `--json`) | **Implemented (Wave 3+, hardened Wave 6–9)** | Verified hardware-free against `SimDevice` in `crates/cq-sentinel/tests/integration.rs` (handshake, `bridge.ping`, `engine.getState`, `source.start` pushing all 5 binary frame tags, `rigctl` round-trip, Thin-Stream edge cases). **`41/41` `BridgeRpcCall` variants exhaustively handled in `serve.rs`** (compiler-enforced, zero catch-all fallthrough stubs left) with RX-only default + `check_tx_loopback_ready` enforcement (see [`BRIDGE_PROTOCOL_VECTORS.md` §4.2](./BRIDGE_PROTOCOL_VECTORS.md#42-wave-9-servers-dispatch-coverage-41-bridgerpccall-variants)). |
| **`cq-sentinel mcp`** (stdio JSON-RPC 2.0, 14 tools, `JobId`, ~4 KB cap, RX-only default) | **Implemented (Wave 3+, hardened Wave 8–9)** | Verified in `integration.rs` and `mcp.rs` unit tests (`initialize`, `tools/list`, RX-only guard blocking `rf_tx_loopback arm`, async `rf_satellite` + `rf_job_cancel`, JSON-RPC `-32600` & async cancel-race fixes in W8-2 `672a960`). |
| **`session.json` discovery descriptor** (`SessionInfo`, camelCase) | **Implemented (Wave 3)** | Written by `cq-sentinel serve` at `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback temp dir) and auto-loaded by `cq-sentinel mcp`. |
| **`cq-protocol`** (`SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG`, `ThinStreamPacket`, `BridgeRpcCall`, `rigctl`) | **Implemented (Wave 1+, docs aligned Wave 6)** | Unit tests passing in `cq-protocol` (26 tests). `cq-sentinel` has 36 tests (17 unit + 5 `bridge_vectors` + 1 `doctor_cli` + 13 `integration`). Workspace suite (Wave 10): **208/208 passing**. |
| **Physical SDR Hardware & Verification** (RTL-SDR Blog V4, `rtl_tcp://`, PlutoSDR, SpyServer) | **RTL-SDR verified on real RF; other backends scaffolding** | Per [README Verification Status](../../README.md#verification-status), `cq-sentinel serve` supports real hardware (`rtlsdr://` auto-detected when plugged in, plus `rtl_tcp://`; `--device sim` selects the simulator). Verified on RTL-SDR Blog V4: 4.5 h soak @ `2.048 MSPS` (0 drops), physical USB hot-unplug/replug recovery (`Dev 022 → 023`, same `serve` PID), live ADS-B (406 msgs in `serve`, 120 frames/5 s HIL), Meteor-M2 LRPT 72k (3,860 RS-valid CADUs), NFM/CTCSS/SigMF on `438.650 MHz`, and `serve` + `mcp` e2e. **Not yet verified on real hardware:** `pluto://`, `spyserver://`, HackRF, Airspy, SoapySDR (scaffolding only), and the `arm64` release binary on a Raspberry Pi. |

---

## 1. Architecture Shift: Daemon + Thin Client

Modeled on `mpv` / `dockerd`, **CQ Studio** never embeds the DSP engine inside the Tauri/webview process lifecycle:

- **`cq-sentinel serve`** owns the SDR hardware, `DeviceArbiter`, SigMF recordings, satellite passes, `rigctl` TCP (`:4532`), and WebSocket bridge (`:5259`).
- **CQ Studio** is a thin UI client talking to `cq-sentinel` over WebSocket (`cq-protocol`).
- If the CQ Studio window closes or crashes, active SigMF recordings, scheduled Meteor/NOAA passes, and MCP sessions keep running uninterrupted.
- `cq-sentinel mcp` and CQ Studio are clients of the same live daemon, which alone owns the receiver.

```mermaid
flowchart LR
    CLI["cq-sentinel CLI"] -->|"in-process or session.json"| S["cq-sentinel serve (native sidecar)"]
    MCP["cq-sentinel mcp (stdio)"] -->|"session.json"| S
    UI["CQ Studio (Tauri v2 + React 19)"] -->|"WS :5259 (JSON-RPC + binary frames)"| S
    RIG["Hamlib / rigctl clients"] -->|"TCP :4532"| S
    S --> HW["DeviceArbiter + SdrBackend (rtlsdr://, rtl_tcp://, sim; Pluto / SpyServer / HackRF / Airspy not yet HW-verified)"]
```

---

## 2. Sidecar Lifecycle

### 2.1 Tauri v2 Configuration (`tauri.conf.json` & Capabilities)

Bundle the single native `cq-sentinel` binary as an external sidecar (`externalBin`) per target triple:

```json
{
  "bundle": {
    "externalBin": ["binaries/cq-sentinel"]
  }
}
```

Copy [`tauri-sidecar-capabilities.example.json`](./tauri-sidecar-capabilities.example.json) into `src-tauri/capabilities/cq-sentinel.json` to grant least-privilege `tauri-plugin-shell` permissions:
- **Loopback-only by default:** locks `--host` and `--rigctl-host` to `127.0.0.1` (no LAN/WAN exposure unless the user explicitly opts in).
- **RX-only by default:** omits `--allow-loopback-tx` from sidecar rules; `cq-sentinel serve` records `"safetyMode": "rx_only"` and `mcp` blocks `rf_tx_loopback arm`.
- **No extra network capabilities:** avoid adding `http:default` or broad remote `connect-src` CSP rules; connect strictly to `ws://127.0.0.1:<wsPort>`.

### 2.2 Single-Hash Release Guarantee (`tauri-apps/tauri-action`)

To guarantee that the standalone CLI binary and the sidecar bundled inside CQ Studio **never drift**:

1. Build `cq-sentinel` **once** per target (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`). The static Linux (musl) binaries are staged under the `-gnu` name of the Tauri host triple.
2. Copy/stage that exact artifact into `src-tauri/binaries/cq-sentinel-<target-triple>[.exe]`.
3. Verify its SHA-256 matches `SHA256SUMS` before invoking `tauri-apps/tauri-action`.
4. Never compile a second copy inside the Tauri build step.

### 2.3 Startup, Attach-or-Spawn, and Health Check

On launch, the Tauri Rust host performs **attach-or-spawn**:

1. **Discover existing daemon:** Read `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (see §4). Verify the PID is alive and send `bridge.ping` over `wsUrl`.
2. **Spawn if absent/stale:** Launch the sidecar via `tauri-plugin-shell` using the actual Wave 3 flags (never pass legacy `--studio-headless`):
   ```text
   cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1 --rigctl-port 4532 --json
   ```
   Optional flags supported by `cq-sentinel serve` (`crates/cq-sentinel/src/main.rs`): `--no-rigctl`, `--thin-stream`, `--session <path>`. Passing `--json` emits one `SessionInfo` JSON line on stdout as soon as both sockets are bound (supports `--port 0` / `--rigctl-port 0` ephemeral ports).
   Access: the webview's own origin is accepted. A token is only needed if `CQ_SERVE_TOKEN` is set in the sidecar's environment; see [Access control](../guides/remote-pi-thin-stream.md#access-control).
3. **Wait for readiness:** Poll `bridge.ping` (exponential backoff: `50 ms`, `100 ms`, `200 ms`, `400 ms`, timeout `5 s`) until `{ "id": 1, "ok": true, "result": { "pong": true, "clients": 1, "uptimeMs": ..., "port": 5259 } }` is returned.
4. **Hydrate UI state:** Call `engine.getState` once on WebSocket connect to receive the full `BridgeRemoteState` snapshot (`running`, `centerFreq`, `sampleRate`, `viewBandwidth`, `viewOffset`, `fftMin`, `fftMax`, `selectedVfo`, `sources`, `selectedSource`, `audioStreaming`, `audioVfo`, `vfos`, `radio`, `decoders`, `replay`, `sigmf`, `rigctl`, `recorder`, `tx`; `hardwareSchema` is optional and omitted when running `--device sim`).

### 2.4 Graceful Shutdown (`SIGTERM`)

- **Default window close (daemon detached):** Simply close the WebSocket connection. `cq-sentinel serve` continues running so background `watch`, `SatPass`, SigMF recording, and MCP sessions are unaffected.
- **Explicit "Quit Engine" or sidecar-owned teardown:**
  1. Send `SIGTERM` (Unix) / console close signal (Windows) to the sidecar process.
  2. Target contract: disarm TX via `TxSafetyInterlock`, flush open SigMF/WAV/OGG buffers, release `HardwareLease`, remove `session.json`, and exit cleanly within `3 s`. *(Wave 3 note: `serve.rs` removes `session.json` when the accept loop returns; explicit `SIGTERM` signal handling will land alongside live hardware shutdown work under `B-03`.)*
  3. Only escalate to `SIGKILL` after a `5 s` grace timeout.

---

## 3. WebSocket Bridge Mapping Table

See [`BRIDGE_PROTOCOL_VECTORS.md`](./BRIDGE_PROTOCOL_VECTORS.md) for byte-level offsets, verified hex test vectors, Thin-Stream byte-budget math, JSON-RPC examples, and `rigctl` smoke commands.

### 3.1 Binary Frames (Little-Endian, `crates/cq-protocol/src/frames.rs`)

Wire-compatible drop-in replacement for `SdrppBridgeClient.ts`. All multi-byte numeric fields are **little-endian**.

| Tag | Header Size | Wire Layout | CQ Studio Target |
| :--- | :--- | :--- | :--- |
| **`SFFT`** | 32 B | `[magic:4][bin_count:u32][center_freq_hz:f64][sample_rate_hz:f64][min_db:f32][max_db:f32]` + `bin_count * f32` | Live spectrum & waterfall renderer |
| **`SAUD`** | 16 B | `[magic:4][sample_rate_hz:u32][channels:u16][frames:u16][seq:u32]` + `frames * channels * i16` | Web Audio API / AudioWorklet PCM sink |
| **`SMTR`** | 20 B (fixed) | `[magic:4][peak_mag:f32][rms_dbfs:f32][clip_ratio:f32][vfo_snr_db:f32]` | S-meter, clipping LED, SNR readout |
| **`SCON`** | 16 B | `[magic:4][count:u32][snr_db:f32][flags:u32]` + `count * 2 * f32` (`i`, `q`) | Constellation / symbol scatter plot |
| **`SIMG`** | 32 B | `[magic:4][width:u32][row_index:u32][row_count:u32][channels:u16][flags:u16][seq:u32][timestamp_ms:u64]` + `width * row_count * channels * u8` (`channels`: `1` APT gray, `3` LRPT RGB, `4` RGBA; `flags & 0x0001` = final tile) | Progressive NOAA APT & Meteor-M2 LRPT canvas |

### 3.2 Thin-Stream Framing (80–300 KiB/s Budget)

For remote `cq-sentinel serve --thin-stream` deployments (LAN / Tailscale / Raspberry Pi / Bazzite), CQ applies **"compute where the antenna is"** (`crates/cq-protocol/src/thin_stream.rs`):

- **16-byte envelope (`BinaryFrameHeader`):** `[tag:4B][version:u16][flags:u16][sequence:u32][payload_len:u32]` (current version `1`).
- **Bandwidth budget:** Clamped between **80 KiB/s** (`81920`) and **300 KiB/s** (`307200`), defaulting to **150 KiB/s** (`153600`).
- **Default `ThinStreamConfig` profile:** `fft_fps: 20`, `fft_bins: 1024`, `audio_bitrate_kbps: 32`, `allow_raw_iq_on_lan: false` (`86960 B/s` estimated including `SMTR` at 20 Hz).
- **Budget presets (`ThinStreamConfig::for_budget`):**
  - `< 120 KiB/s`: 15 FPS, 1024 bins, 24 kbps audio (`65320 B/s`).
  - `120–219 KiB/s`: 20 FPS, 1024 bins, 32 kbps audio (`86960 B/s`, default).
  - `>= 220 KiB/s`: 30 FPS, 1536 bins, 64 kbps audio (`193680 B/s`).
- **Raw IQ opt-in:** Raw IQ streaming over the network is strictly opt-in (`allow_raw_iq_on_lan: true`).

### 3.3 JSON-RPC Dispatch (`crates/cq-protocol/src/rpc.rs`)

Requests use `{ "id": <u64>, "method": "<name>", "params"?: { ... } }` (camelCase fields); responses return `{ "id": <u64|null>, "ok": <bool>, "result"?: ..., "error"?: "<msg>" }`; unsolicited server pushes use `{ "event": "<name>", "data": ... }` (e.g., `DecoderFrameEvent`).

`BridgeRpcCall` defines **41 typed methods** (**41/41 exhaustively handled in Wave 9 `serve.rs`**, zero catch-all fallthrough stubs left — exact list in [`BRIDGE_PROTOCOL_VECTORS.md` §4.2](./BRIDGE_PROTOCOL_VECTORS.md#42-wave-9-servers-dispatch-coverage-41-bridgerpccall-variants)):

| Domain | RPC Methods | Legacy Owner → V2 Owner |
| :--- | :--- | :--- |
| **Bridge / Engine** | `bridge.ping`, `engine.getState` | `studio_bridge` → `cq-sentinel serve` |
| **Tuner** | `tuner.setFrequency` | `studio_bridge` → `DeviceArbiter` (`Ui` lease) |
| **Source** | `source.select`, `source.start`, `source.stop`, `source.getSchema`, `source.setParams`, `source.refreshDevices` | `sdrpp` sources → `cq-hw::SdrBackend` |
| **Audio / Frontend** | `audio.configure`, `frontend.configure` | `sdrpp` DSP → `cq-dsp` |
| **Replay / SigMF** | `replay.configure`, `replay.dumpLast`, `sigmf.start`, `sigmf.stop`, `sigmf.load` | `studio_bridge` → `cq-engine` (pre-trigger 15–60 s) |
| **Transmitter (TX)** | `tx.getStatus`, `tx.configure`, `tx.setArmed`, `tx.setPtt`, `tx.sendCw` | `studio_tx` → `cq-hw::TxSafetyInterlock` |
| **rigctl** | `rigctl.getStatus`, `rigctl.setEnabled` | `studio_bridge` → `cq-sentinel` TCP `:4532` |
| **VFO Slices** | `vfo.create`, `vfo.remove`, `vfo.select`, `vfo.setOffset`, `vfo.setBandwidth` | `sdrpp` VFOs → `DeviceArbiter` shared `VfoSlice` |
| **Radio Demod** | `radio.setMode`, `radio.setBandwidth`, `radio.setSquelch`, `radio.setDeemphasis`, `radio.setDsp` | `sdrpp` radio → `cq-dsp` |
| **Recorder** | `recorder.start`, `recorder.stop` | `sdrpp` + `ffmpeg` → `cq-engine` (native WAV/`libopus`) |
| **FFT Display** | `fft.setRange` | `studio_bridge` → `cq-sentinel` |
| **Decoders** | `decoders.list`, `decoders.setEnabled`, `decoders.activate` | `sdrpp` modules → `cq-decoders` |
| **APRS iGate** | `aprs.igate.getStatus`, `aprs.igate.configure` | `studio_bridge` → `cq-decoders` (`aprs`) |

> [!NOTE]
> `tx.*` calls over CQ Studio respect `TxSafetyInterlock` (mandatory ITU region bounds such as `ITU-R1` 144–146 MHz / 7.0–7.2 MHz, `totSec: 180` default). In Wave 3 `SimDevice` serve mode, `tx.configure` always enforces `backend: "loopback"`. MCP (`cq-sentinel mcp`) remains strictly **RX-only** by default regardless of CQ Studio UI state.

---

## 4. `session.json` Discovery & Shared `DeviceArbiter`

`cq-sentinel serve` writes a discovery descriptor (`SessionInfo` in [`crates/cq-sentinel/src/mcp.rs`](../../crates/cq-sentinel/src/mcp.rs)) on startup and removes it on graceful exit:

- **Default path (`default_session_path`):** `$XDG_RUNTIME_DIR/cq-sentinel/session.json`
- **Fallback (when `XDG_RUNTIME_DIR` is unset):** `<std::env::temp_dir()>/cq-sentinel/session.json`
- **Override:** `--session <path>` on both `serve` and `mcp`.

### Exact Wave 3 Schema (`camelCase`)

```json
{
  "version": "0.1.0-alpha.2",
  "pid": 4182,
  "wsUrl": "ws://127.0.0.1:5259",
  "wsPort": 5259,
  "rigctlPort": 4532,
  "thinStream": false,
  "safetyMode": "rx_only"
}
```

### How Clients Share One `DeviceArbiter`

1. **CQ Studio** attaches to `wsUrl` and holds a **`Ui` (priority `2`)** lease when tuning interactively.
2. **`cq-sentinel mcp`** finds the daemon through `session.json` or `--server`, connects to its WebSocket like any other client and reports `"attached": true` in `initialize.result.serverInfo` when it answers. It takes no `DeviceArbiter` lease of its own there: its requests act like the UI's.
3. **One-shot CLI commands** (`tune`, `spectrum`, `decode`, `record`) are designed to detect `session.json` and route through the running daemon when present.
4. **Zero-retune sharing:** Any number of `VfoSlice` consumers fit inside one dongle's LO passband simultaneously whenever `|freq - center_freq| + bw/2 <= 0.42 * sample_rate`.
5. **Preemption order (design; `serve` does not apply it between its clients yet):** `Tx (4) > SatPass (3) > Ui (2) > Mcp (1) > IdleScan (0)`, with a 30 s UI warning hook emitted before a scheduled `SatPass` preempts an active `Ui` lease.

---

## 5. Legacy Dependency Removal Checklist

Remove all legacy V1 runtime dependencies and launch paths from the CQ Studio repository and packaging scripts:

- [ ] **`sdrpp` / `sdrpp --studio-headless` / `studio_bridge` / `studio_tx`:** Remove binary bundling, C++ build steps, and `--studio-headless` spawn flags. Replace with `binaries/cq-sentinel`.
- [ ] **Node.js `mcp_sdrstudio`:** Remove sidecar launch config and npm/node runtime requirements from Tauri packaging. Direct users to native `cq-sentinel mcp` (zero-config stdio: `["cq-sentinel", "mcp"]`).
- [ ] **`ffmpeg`:** Remove audio transcode/recording shell-outs. Audio clips and recordings use native `cq-engine` WAV and static `libopus` OGG-Opus.
- [ ] **`satdump`:** Remove from default installation and NOAA APT / Meteor-M2 LRPT pipelines (native Rust `SIMG` streaming is tracked in [`docs/rfcs/0001-meteor-m2-lrpt.md`](../rfcs/0001-meteor-m2-lrpt.md); real-pass parity pending `B-03`). *(Optional: CQ Studio may still coordinate a user-installed external SatDump via `DeviceArbiter` strictly for niche L-band satellites such as GOES, Inmarsat, HRPT, or Orbcomm — never `kill -9`.)*
- [ ] **`python`:** Remove Python helper scripts, PIL image post-processing, and venv setup. PNG output is handled natively via the Rust `png` crate.
- [ ] **Legacy `SDRStudio` TX band limits:** Verify no UI presets allow 146–148 MHz or 7.2–7.3 MHz in `ITU-R1`; let `hardwareSchema` / `TxSafetyInterlock` (`bandAllowed`) drive UI gating.
- [ ] **Brand / updater endpoints:** Point Tauri updater configs and docs links to `cqradio.app`.
