# CQ Studio Sidecar Integration Guide (`cq-sentinel serve`)

> Drop-in migration guide for wiring the **Tauri v2 + React 19 CQ Studio** desktop application to **`cq-sentinel serve`** as its single native sidecar — replacing legacy `sdrpp --studio-headless` and the Node.js `mcp_sdrstudio` wrapper.

---

## 1. Architecture Shift: Daemon + Thin Client

Modeled on `mpv` / `dockerd`, **CQ Studio** never embeds the DSP engine inside the Tauri/webview process lifecycle:

- **`cq-sentinel serve`** owns the SDR hardware, `DeviceArbiter`, SigMF recordings, satellite passes, `rigctl` TCP (`:4532`), and WebSocket bridge (`:5259`).
- **CQ Studio** is a thin UI client talking to `cq-sentinel` over WebSocket (`cq-protocol`).
- If the CQ Studio window closes or crashes, active SigMF recordings, scheduled Meteor/NOAA passes, and MCP sessions keep running uninterrupted.
- CLI, `cq-sentinel mcp`, and CQ Studio all discover the same live daemon and share one `DeviceArbiter`.

```mermaid
flowchart LR
    CLI["cq-sentinel CLI"] -->|"in-process or session.json"| S["cq-sentinel serve (native sidecar)"]
    MCP["cq-sentinel mcp (stdio/HTTP)"] -->|"session.json"| S
    UI["CQ Studio (Tauri v2 + React 19)"] -->|"WS :5259 (JSON-RPC + binary frames)"| S
    RIG["Hamlib / rigctl clients"] -->|"TCP :4532"| S
    S --> HW["DeviceArbiter + SdrBackend (Blog V4 / Pluto / HackRF / Airspy / Sim)"]
```

---

## 2. Sidecar Lifecycle

### 2.1 Tauri v2 Configuration (`tauri.conf.json`)

Bundle the single native `cq-sentinel` binary as an external sidecar (`externalBin`) per target triple:

```json
{
  "bundle": {
    "externalBin": ["binaries/cq-sentinel"]
  }
}
```

### 2.2 Single-Hash Release Guarantee (`tauri-apps/tauri-action`)

To guarantee that the standalone CLI binary and the sidecar bundled inside CQ Studio **never drift**:

1. Build `cq-sentinel` **once** per target (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`).
2. Copy/stage that exact artifact into `src-tauri/binaries/cq-sentinel-<target-triple>[.exe]`.
3. Verify its SHA-256 matches `SHA256SUMS` before invoking `tauri-apps/tauri-action`.
4. Never compile a second copy inside the Tauri build step.

### 2.3 Startup, Attach-or-Spawn, and Health Check

On launch, the Tauri Rust host performs **attach-or-spawn**:

1. **Discover existing daemon:** Read `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (see §4). Verify the PID is alive and send `bridge.ping` over `ws_url`.
2. **Spawn if absent/stale:** Launch the sidecar via `tauri-plugin-shell` with `cq-sentinel serve --port 5259 --rigctl-port 4532` (never pass `--studio-headless`; that flag belonged to legacy `sdrpp`).
3. **Wait for readiness:** Poll `bridge.ping` (exponential backoff: `50 ms`, `100 ms`, `200 ms`, `400 ms`, timeout `5 s`) until `{ "ok": true, "result": { "pong": true, "port": 5259, ... } }` is returned.
4. **Hydrate UI state:** Call `engine.getState` once on WebSocket connect to receive the full `BridgeRemoteState` snapshot (`running`, `centerFreq`, `sampleRate`, `vfos`, `radio`, `decoders`, `replay`, `sigmf`, `rigctl`, `recorder`, `tx`, `hardwareSchema`).

### 2.4 Graceful Shutdown (`SIGTERM`)

- **Default window close (daemon detached):** Simply close the WebSocket connection. `cq-sentinel serve` continues running so background `watch`, `SatPass`, SigMF recording, and MCP sessions are unaffected.
- **Explicit "Quit Engine" or sidecar-owned teardown:**
  1. Send `SIGTERM` (Unix) / console close signal (Windows) to the sidecar process.
  2. `cq-sentinel` disarms TX via `TxSafetyInterlock`, flushes open SigMF/WAV/OGG buffers, releases `HardwareLease`, removes `session.json`, and exits cleanly within `3 s`.
  3. Only escalate to `SIGKILL` after a `5 s` grace timeout.

---

## 3. WebSocket Bridge Mapping Table

### 3.1 Binary Frames (Little-Endian, `crates/cq-protocol/src/frames.rs`)

Wire-compatible drop-in replacement for `SdrppBridgeClient.ts`. All multi-byte numeric fields are **little-endian**.

| Tag | Header Size | Wire Layout | CQ Studio Target |
| :--- | :--- | :--- | :--- |
| **`SFFT`** | 32 B | `[magic:4][bin_count:u32][center_freq_hz:f64][sample_rate_hz:f64][min_db:f32][max_db:f32]` + `bin_count * f32` | Live spectrum & waterfall renderer |
| **`SAUD`** | 16 B | `[magic:4][sample_rate_hz:u32][channels:u16][frames:u16][seq:u32]` + `frames * channels * i16` | Web Audio API / AudioWorklet PCM sink |
| **`SMTR`** | 20 B (fixed) | `[magic:4][peak_mag:f32][rms_dbfs:f32][clip_ratio:f32][vfo_snr_db:f32]` | S-meter, clipping LED, SNR readout |
| **`SCON`** | 16 B | `[magic:4][count:u32][snr_db:f32][flags:u32]` + `count * 2 * f32` (`i`, `q`) | Constellation / symbol scatter plot |
| **`SIMG`** | 32 B | `[magic:4][width:u32][row_index:u32][row_count:u32][channels:u16][flags:u16][seq:u32][timestamp_ms:u64]` + `width * row_count * channels * u8` (`channels`: `1` APT gray, `3` LRPT RGB, `4` RGBA; `flags & 0x0001` = final tile) | Progressive NOAA APT & Meteor-M2 LRPT canvas |

### 3.2 Thin-Stream Framing (80–300 KB/s Default)

For remote `cq-sentinel serve` deployments (LAN / Tailscale / Raspberry Pi / Bazzite), CQ applies **"compute where the antenna is"** (`crates/cq-protocol/src/thin_stream.rs`):

- **16-byte envelope (`BinaryFrameHeader`):** `[tag:4B][version:u16][flags:u16][sequence:u32][payload_len:u32]` (current version `1`).
- **Bandwidth budget:** Clamped between **80 KB/s** (`THIN_STREAM_MIN_BYTES_PER_SEC`) and **300 KB/s** (`THIN_STREAM_MAX_BYTES_PER_SEC`), defaulting to **150 KB/s** (`THIN_STREAM_DEFAULT_BYTES_PER_SEC`).
- **Default `ThinStreamConfig` profile:** `fft_fps: 20`, `fft_bins: 1024`, `audio_bitrate_kbps: 32` (`Opus` via static `libopus`; `Pcm16` optional), `allow_raw_iq_on_lan: false`.
- **Budget presets (`ThinStreamConfig::for_budget`):**
  - `< 120 KB/s`: 15 FPS, 1024 bins, 24 kbps audio.
  - `120–219 KB/s`: 20 FPS, 1024 bins, 32 kbps audio (default).
  - `>= 220 KB/s`: 30 FPS, 1536 bins, 64 kbps audio.
- **Meter cadence:** `SMTR` sent at 20 Hz (`400 B/s`). Raw IQ streaming over the network is strictly opt-in (`allow_raw_iq_on_lan: true`).

### 3.3 JSON-RPC Dispatch (`crates/cq-protocol/src/rpc.rs`)

Requests use `{ "id": <u64>, "method": "<name>", "params": { ... } }` (camelCase fields); responses return `{ "id": <u64|null>, "ok": <bool>, "result"?: ..., "error"?: "<msg>" }`; unsolicited server pushes use `{ "event": "<name>", "data": ... }` (e.g., `DecoderFrameEvent`).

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
> `tx.*` calls over CQ Studio respect `TxSafetyInterlock` (mandatory ITU region bounds such as `ITU-R1` 144–146 MHz / 7.0–7.2 MHz, TOT, and 500 ms dead-man's switch). MCP (`cq-sentinel mcp`) remains strictly **RX-only + Loopback-TX** by default regardless of CQ Studio UI state.

---

## 4. `session.json` Discovery & Shared `DeviceArbiter`

`cq-sentinel serve` writes an atomic discovery descriptor on startup and removes it on graceful exit:

- **Linux / BSD:** `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback `/run/user/$UID/cq-sentinel/session.json` or temp dir with `0600` perms)
- **macOS:** `$TMPDIR/cq-sentinel/session.json`
- **Windows:** `%LOCALAPPDATA%\cq-sentinel\session.json`

### Example Schema

```json
{
  "version": 1,
  "pid": 4182,
  "ws_url": "ws://127.0.0.1:5259",
  "rigctl_addr": "127.0.0.1:4532",
  "itu_region": "itu-r1-es",
  "started_at_ms": 1735150000000
}
```

### How Clients Share One `DeviceArbiter`

1. **CQ Studio** attaches to `ws_url` and holds a **`Ui` (priority `2`)** lease when tuning interactively.
2. **`cq-sentinel mcp`** auto-attaches to `session.json` instead of opening a conflicting USB handle, submitting requests at **`Mcp` (priority `1`)**.
3. **One-shot CLI commands** (`tune`, `spectrum`, `decode`, `record`) detect `session.json` and route through the running daemon when present.
4. **Zero-retune sharing:** Any number of `VfoSlice` consumers fit inside one dongle's LO passband simultaneously whenever `|freq - center_freq| + bw/2 <= 0.42 * sample_rate`.
5. **Preemption order:** `Tx (4) > SatPass (3) > Ui (2) > Mcp (1) > IdleScan (0)`, with a 30 s UI warning hook emitted before a scheduled `SatPass` preempts an active `Ui` lease.

---

## 5. Legacy Dependency Removal Checklist

Remove all legacy V1 runtime dependencies and launch paths from the CQ Studio repository and packaging scripts:

- [ ] **`sdrpp` / `sdrpp --studio-headless` / `studio_bridge` / `studio_tx`:** Remove binary bundling, C++ build steps, and `--studio-headless` spawn flags. Replace with `binaries/cq-sentinel`.
- [ ] **Node.js `mcp_sdrstudio`:** Remove sidecar launch config and npm/node runtime requirements from Tauri packaging. Direct users to native `cq-sentinel mcp` (zero-config stdio: `["cq-sentinel", "mcp"]`).
- [ ] **`ffmpeg`:** Remove audio transcode/recording shell-outs. Audio clips and recordings use native `cq-engine` WAV and static `libopus` OGG-Opus.
- [ ] **`satdump`:** Remove from default installation and NOAA APT / Meteor-M2 LRPT pipelines (native Rust `SIMG` streaming lands in Phase 4). *(Optional: CQ Studio may still coordinate a user-installed external SatDump via `DeviceArbiter` strictly for niche L-band satellites such as GOES, Inmarsat, HRPT, or Orbcomm — never `kill -9`.)*
- [ ] **`python`:** Remove Python helper scripts, PIL image post-processing, and venv setup. PNG output is handled natively via the Rust `png` crate.
- [ ] **Legacy `SDRStudio` TX band limits:** Verify no UI presets allow 146–148 MHz or 7.2–7.3 MHz in `ITU-R1`; let `hardwareSchema` / `TxSafetyInterlock` (`bandAllowed`) drive UI gating.
- [ ] **Brand / updater endpoints:** Point Tauri updater configs and docs links to `cqradio.dev` (see `docs/OSS_STRATEGY.md`).
