# CQ Studio Bridge Protocol Vectors (`cq-sentinel serve` & `cq-protocol`)

> Deterministic wire-format reference generated directly from `origin/main` (`403afa7`, Wave 10):
> [`crates/cq-protocol/src/frames.rs`](../../crates/cq-protocol/src/frames.rs),
> [`crates/cq-protocol/src/thin_stream.rs`](../../crates/cq-protocol/src/thin_stream.rs),
> [`crates/cq-protocol/src/rpc.rs`](../../crates/cq-protocol/src/rpc.rs),
> [`crates/cq-protocol/src/rigctl.rs`](../../crates/cq-protocol/src/rigctl.rs),
> [`crates/cq-protocol/src/lib.rs`](../../crates/cq-protocol/src/lib.rs),
> [`crates/cq-sentinel/src/serve.rs`](../../crates/cq-sentinel/src/serve.rs),
> [`crates/cq-sentinel/src/mcp.rs`](../../crates/cq-sentinel/src/mcp.rs), and
> [`crates/cq-sentinel/src/ws.rs`](../../crates/cq-sentinel/src/ws.rs).

All multi-byte numeric fields are **little-endian** IEEE 754 floats or two's-complement integers.
Every hex vector below was generated and round-trip verified in Python against the exact unit-test fixtures in `cq-protocol`.
Cross-language parity tests live in [`crates/cq-sentinel/tests/bridge_vectors.rs`](../../crates/cq-sentinel/tests/bridge_vectors.rs) (Rust) and [`apps/cq-studio/tests/bridge-protocol.test.mjs`](../../apps/cq-studio/tests/bridge-protocol.test.mjs) (TypeScript via `npm test`, 15 tests, zero extra deps; enforces `decodeSimg` rejecting zero-pixel dimensions).

---

## 1. WebSocket Transport (`cq-sentinel serve`)

- **Default bind:** `ws://127.0.0.1:5259` (`--host`, `--port`).
- **Handshake:** Pure-Rust RFC 6455 (`HTTP/1.1 101 Switching Protocols`, SHA-1 `Sec-WebSocket-Accept` with GUID `258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).
- **Access:** `Origin`, when present, must be a loopback page, the Tauri app or `--allow-origin` (`403`). With `CQ_SERVE_TOKEN` set, offer the subprotocols `cq` and `cq.token.<token>` (the server selects `cq`) or send `Authorization: Bearer <token>` (`401`). Without it, `Host` must be a loopback name or `--allow-host` (`403`). See [Access control](../guides/remote-pi-thin-stream.md#access-control).
- **Max frame size:** `16 MiB` (`16 * 1024 * 1024` bytes) in `crates/cq-sentinel/src/ws.rs`.
- **Text frames (opcode `0x1`):** JSON-RPC requests (`BridgeRpcRequest`) and responses (`BridgeRpcResponse`).
- **Binary frames (opcode `0x2`):**
  - Server → client: raw `SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG` frames by default, or wrapped in a 16-byte `BinaryFrameHeader` envelope when `--thin-stream` is passed.
  - Client → server: sending the 4-byte ASCII payload `SYNC` (`53 59 4e 43`) requests an immediate `SFFT` + `SMTR` snapshot pair.
  - Trigger on RPC: calling `source.start` emits its JSON response followed by one snapshot burst of all five binary frames in order: `SFFT`, `SMTR`, `SAUD` (64 mono `i16` samples at 48 kHz), `SCON` (16 I/Q points), `SIMG` (8×1 grayscale stub with `FLAG_FINAL_TILE`).

---

## 2. Binary Frame Layouts & Verified Hex Vectors

### 2.1 `SFFT` — Spectrum FFT Line (32 B header + `bin_count * 4` B)

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `magic` | ASCII `"SFFT"` (`53 46 46 54`) |
| `4` | 4 | `u32` | `bin_count_and_flags` | Bit 31 (`0x8000_0000`) = `SFFT_FLAG_U8` (`0` → `f32`, `1` → quantized `u8`). Bits `0..30` (`0x7FFF_FFFF`) = `bin_count` (`> 0`). |
| `8` | 8 | `f64` | `center_freq_hz` | RF LO center frequency in Hz |
| `16` | 8 | `f64` | `sample_rate_hz` | Sample rate in Hz |
| `24` | 4 | `f32` | `min_db` | Display / quantization floor in dBFS |
| `28` | 4 | `f32` | `max_db` | Display / quantization ceiling in dBFS |
| `32` | `4*N` or `1*N` | `f32[N]` or `u8[N]` | `bins` | FFT magnitude bins in dBFS (or quantized `u8`: `db = min_db + byte * (max_db - min_db) / 255`) |

**Test vector** (`f32`, matches `frames::tests::sfft_round_trip_matches_bridge_layout`):
- `center_freq_hz = 145500000.0`, `sample_rate_hz = 2048000.0`, `min_db = -120.0`, `max_db = -10.0`
- `bins = [-95.5, -80.25, -42.0, -90.0]` (`bin_count = 4`, total **48 bytes**)

```text
0000: 53 46 46 54 04 00 00 00 00 00 00 c0 4e 58 a1 41  SFFT........NX.A
0010: 00 00 00 00 00 40 3f 41 00 00 f0 c2 00 00 20 c1  .....@?A...... .
0020: 00 00 bf c2 00 80 a0 c2 00 00 28 c2 00 00 b4 c2  ..........(.....
```

**Test vector** (`u8`, used by default with `--thin-stream`, matches `frames::tests::sfft_u8_round_trip_saturation_and_canonical_vector`):
- `center_freq_hz = 145500000.0`, `sample_rate_hz = 2048000.0`, `min_db = -110.0`, `max_db = -10.0`
- `bins = [-120.0, -60.0, -10.0, 5.0]` → quantized `[0, 128, 255, 255]` (`bin_count = 4`, flag `0x8000_0000`, total **36 bytes**)

```text
0000: 53 46 46 54 04 00 00 80 00 00 00 c0 4e 58 a1 41  SFFT........NX.A
0010: 00 00 00 00 00 40 3f 41 00 00 dc c2 00 00 20 c1  .....@?A...... .
0020: 00 80 ff ff                                      ....
```

**Opt-in spectrum push RPC (`frontend.configure`)**:
- `spectrumPush?: boolean` — enables/disables continuous server-pushed `SFFT` + `SMTR` frames for this WebSocket connection (default `false`; clients that omit it keep legacy `SYNC` polling).
- `sfftEncoding?: "f32" | "u8"` — overrides the `SFFT` bin encoding for this connection (default `"u8"` under `--thin-stream`, `"f32"` otherwise).
- `engine.getState.live` advertises `spectrumPushSupported`, `spectrumFps`, `thinStream`, and `sfftEncoding`.

### 2.2 `SAUD` — Interleaved PCM16 Audio (16 B header + `frames * channels * 2` B)

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `magic` | ASCII `"SAUD"` (`53 41 55 44`) |
| `4` | 4 | `u32` | `sample_rate_hz` | Audio sample rate (e.g., `48000`) |
| `8` | 2 | `u16` | `channels` | Channel count (`1` mono, `2` stereo) |
| `10` | 2 | `u16` | `frames` | Sample frames per channel |
| `12` | 4 | `u32` | `seq` | Monotonic frame sequence number |
| `16` | `2*F*C` | `i16[F*C]` | `pcm` | Interleaved signed 16-bit PCM (`frames * channels > 0`) |

**Test vector** (matches `frames::tests::saud_round_trip_matches_bridge_layout`):
- `sample_rate_hz = 48000`, `channels = 2`, `frames = 3`, `seq = 99`
- `pcm = [-1000, 1000, 0, 500, -500, 32767]` (total **28 bytes**)

```text
0000: 53 41 55 44 80 bb 00 00 02 00 03 00 63 00 00 00  SAUD........c...
0010: 18 fc e8 03 00 00 f4 01 0c fe ff 7f              ............
```

### 2.3 `SMTR` — RF Meter Telemetry (fixed 20 B)

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `magic` | ASCII `"SMTR"` (`53 4d 54 52`) |
| `4` | 4 | `f32` | `peak_mag` | Linear peak complex sample magnitude |
| `8` | 4 | `f32` | `rms_dbfs` | Mean power in dBFS |
| `12` | 4 | `f32` | `clip_ratio` | Fraction of clipped samples (`0.0..=1.0`) |
| `16` | 4 | `f32` | `vfo_snr_db` | Estimated VFO SNR in dB |

**Test vector** (matches `frames::tests::smtr_round_trip_matches_bridge_layout`):
- `peak_mag = 0.75`, `rms_dbfs = -18.5`, `clip_ratio = 0.001` (`f32`), `vfo_snr_db = 24.25` (total **20 bytes**)

```text
0000: 53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a  SMTR..@?....o..:
0010: 00 00 c2 41                                      ...A
```

### 2.4 `SCON` — Constellation / Symbol Scatter Plot (16 B header + `count * 8` B)

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `magic` | ASCII `"SCON"` (`53 43 4f 4e`) |
| `4` | 4 | `u32` | `count` | Number of I/Q points (`> 0`) |
| `8` | 4 | `f32` | `snr_db` | Symbol SNR estimate in dB |
| `12` | 4 | `u32` | `flags` | Decoder-specific status flags |
| `16` | `8*N` | `(f32, f32)[N]` | `points` | Pairs of `(i, q)` coordinates |

**Test vector** (matches `frames::tests::scon_round_trip_matches_bridge_layout`):
- `count = 2`, `snr_db = 14.5`, `flags = 3`
- `points = [(0.707, 0.707), (-0.707, 0.707)]` (`f32`, total **32 bytes**)

```text
0000: 53 43 4f 4e 02 00 00 00 00 00 68 41 03 00 00 00  SCON......hA....
0010: f4 fd 34 3f f4 fd 34 3f f4 fd 34 bf f4 fd 34 3f  ..4?..4?..4...4?
```

### 2.5 `SIMG` — Progressive Satellite Imagery Tile (32 B header + `width * row_count * channels` B)

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `magic` | ASCII `"SIMG"` (`53 49 4d 47`) |
| `4` | 4 | `u32` | `width` | Row width in pixels |
| `8` | 4 | `u32` | `row_index` | Zero-based starting row index |
| `12` | 4 | `u32` | `row_count` | Number of rows in this tile |
| `16` | 2 | `u16` | `channels` | `1` = APT gray, `3` = LRPT RGB, `4` = RGBA |
| `18` | 2 | `u16` | `flags` | Bit `0x0001` = `FLAG_FINAL_TILE` |
| `20` | 4 | `u32` | `seq` | Monotonic tile sequence number |
| `24` | 8 | `u64` | `timestamp_ms` | Unix epoch milliseconds |
| `32` | `W*R*C` | `u8[W*R*C]` | `pixels` | Tightly packed row-major unsigned 8-bit pixels (exact length required) |

> **Validation note:** Unlike `SFFT`/`SAUD`/`SCON` (which accept trailing bytes where `actual_payload >= declared`), `SIMG::decode` strictly requires `actual_payload == width * row_count * channels`. Both Rust and TypeScript (`decodeSimg`) also reject zero-pixel dimensions (`width * row_count * channels == 0`).

**Test vector** (matches `frames::tests::simg_round_trip`):
- `width = 4`, `row_index = 12`, `row_count = 2`, `channels = 3`, `flags = 0x0001`, `seq = 55`, `timestamp_ms = 1735150000000`
- `pixels = [0, 1, 2, ..., 23]` (total **56 bytes**)

```text
0000: 53 49 4d 47 04 00 00 00 0c 00 00 00 02 00 00 00  SIMG............
0010: 03 00 01 00 37 00 00 00 80 d7 ff fe 93 01 00 00  ....7...........
0020: 00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f  ................
0030: 10 11 12 13 14 15 16 17                          ........
```

---

## 3. Thin-Stream Envelope (`BinaryFrameHeader` / `ThinStreamPacket`)

When `cq-sentinel serve --thin-stream` is enabled, every binary frame payload is prefixed with the fixed **16-byte** `BinaryFrameHeader` (`crates/cq-protocol/src/lib.rs`, `FRAME_HEADER_LEN = 16`). Note that the inner `SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG` frame keeps its own 4-byte magic tag inside `payload`.

| Offset | Size | Type | Field | Notes |
| ---: | ---: | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | `tag` | `"SFFT"`, `"SAUD"`, `"SMTR"`, `"SCON"`, or `"SIMG"` |
| `4` | 2 | `u16` | `version` | `BinaryFrameHeader::CURRENT_VERSION = 1` |
| `6` | 2 | `u16` | `flags` | Reserved (`0` by default) |
| `8` | 4 | `u32` | `sequence` | Wrapping `u32` counter from `ServeState::next_seq()` |
| `12` | 4 | `u32` | `payload_len` | Exact byte length of `payload` following offset `16` |
| `16` | `L` | `[u8; L]` | `payload` | Exact inner wire frame bytes (`actual == payload_len` enforced) |

### 3.1 Verified Hex Vectors

**Generic envelope** (matches `thin_stream::tests::thin_stream_packet_round_trip`):
- `tag = "SFFT"`, `version = 1`, `flags = 0`, `sequence = 12`, `payload_len = 4`, `payload = [0x01, 0x02, 0x03, 0x04]` (total **20 bytes**)

```text
0000: 53 46 46 54 01 00 00 00 0c 00 00 00 04 00 00 00  SFFT............
0010: 01 02 03 04                                      ....
```

**Wrapped `SMTR` frame** (`sequence = 7`, `payload_len = 20`, total **36 bytes**):

```text
0000: 53 4d 54 52 01 00 00 00 07 00 00 00 14 00 00 00  SMTR............
0010: 53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a  SMTR..@?....o..:
0020: 00 00 c2 41                                      ...A
```

### 3.2 Budget Formula & Presets (`ThinStreamConfig`)

`estimated_bytes_per_sec = fft_fps * (32 + fft_bins * 4) + (audio_bitrate_kbps * 1000) / 8 + 20 * 20`

Bounds: `THIN_STREAM_MIN_BYTES_PER_SEC = 81920` (80 KiB/s), `DEFAULT = 153600` (150 KiB/s), `MAX = 307200` (300 KiB/s).

| Preset (`for_budget`) | `fft_fps` | `fft_bins` | `audio_bitrate_kbps` | `allow_raw_iq_on_lan` | Estimated B/s |
| :--- | ---: | ---: | ---: | :--- | ---: |
| `< 120 KiB/s` | 15 | 1024 | 24 | `false` | `65320` (63.79 KiB/s) |
| `120–219 KiB/s` (default) | 20 | 1024 | 32 | `false` | `86960` (84.92 KiB/s) |
| `>= 220 KiB/s` | 30 | 1536 | 64 | `false` | `193680` (189.14 KiB/s) |

---

## 4. `BridgeRpcCall` JSON-RPC Examples & Wave 9 Dispatch Matrix

Envelope types (`crates/cq-protocol/src/rpc.rs`):
- **Request:** `{ "id": <u64>, "method": "<name>", "params"?: { ... } }` (omit `params` for unit variants).
- **Response:** `{ "id": <u64|null>, "ok": <bool>, "result"?: <value>, "error"?: "<msg>" }`.
- **Server Event:** `{ "event": "<name>", "data": <value> }` (e.g. `DecoderFrameEvent`).

### 4.1 Representative Request / Response Pairs

#### `bridge.ping`
```json
// Request
{"id": 1, "method": "bridge.ping"}
// Response
{"id": 1, "ok": true, "result": {"pong": true, "clients": 1, "uptimeMs": 42, "port": 5259}}
```

#### `engine.getState` (initial `ServeState::new` snapshot)
```json
// Request
{"id": 2, "method": "engine.getState"}
// Response (abbreviated decoders list; 13 total from DecoderRegistry)
{
  "id": 2,
  "ok": true,
  "result": {
    "running": true,
    "centerFreq": 145775000.0,
    "sampleRate": 2048000.0,
    "viewBandwidth": 2048000.0,
    "viewOffset": 0.0,
    "fftMin": -110.0,
    "fftMax": -10.0,
    "selectedVfo": "Radio",
    "sources": ["sim:0"],
    "selectedSource": "sim:0",
    "audioStreaming": false,
    "audioVfo": "Radio",
    "vfos": [{"name": "Radio", "offset": 0.0, "bandwidth": 12500.0, "reference": 0}],
    "radio": {
      "available": true,
      "instance": "Radio",
      "mode": "NFM",
      "bandwidth": 12500.0,
      "squelchEnabled": false,
      "squelchLevel": -60.0,
      "deemphasisUs": 50,
      "nbEnabled": false,
      "fmnrEnabled": false,
      "highPass": false
    },
    "decoders": [
      {"instance": "adsb", "module": "adsb", "enabled": false},
      {"instance": "aprs", "module": "aprs", "enabled": false}
    ],
    "replay": {"enabled": false, "seconds": 30},
    "sigmf": {"active": false},
    "rigctl": {"listening": true, "clientConnected": false, "host": "127.0.0.1", "port": 4532},
    "recorder": {"active": false},
    "tx": {
      "available": true,
      "armed": false,
      "transmitting": false,
      "backend": "loopback",
      "availableBackends": ["loopback"],
      "mode": "CW",
      "freqHz": 145775000.0,
      "sampleRateHz": 2048000.0,
      "txGainDb": 0.0,
      "cwWpm": 20,
      "totSec": 180,
      "elapsedSec": 0.0,
      "bandAllowed": true,
      "samplesEmitted": 0,
      "lastError": null
    }
  }
}
```

#### `tuner.setFrequency`
```json
// Request
{"id": 3, "method": "tuner.setFrequency", "params": {"freq": 145500000.0, "vfo": "Radio", "mode": "normal"}}
// Response
{"id": 3, "ok": true, "result": {"centerFreq": 145500000.0}}
```

#### `source.start`
```json
// Request
{"id": 4, "method": "source.start"}
// Response (followed immediately by 5 binary frames: SFFT, SMTR, SAUD, SCON, SIMG)
{"id": 4, "ok": true, "result": {"running": true}}
```

#### `decoders.activate` & `decoders.setEnabled`
```json
// Request
{"id": 5, "method": "decoders.activate", "params": {"module": "aprs", "enabled": true}}
// Response
{"id": 5, "ok": true, "result": {"module": "aprs", "enabled": true}}
```

#### `vfo.create` / `radio.setSquelch` / `audio.configure` / `fft.setRange`
```json
{"id": 6, "method": "vfo.create", "params": {"name": "APRS", "offset": 25000.0, "bandwidth": 12500.0}}
{"id": 7, "method": "radio.setSquelch", "params": {"enabled": true, "level": -55.0}}
{"id": 8, "method": "audio.configure", "params": {"enabled": true, "vfo": "Radio"}}
{"id": 9, "method": "fft.setRange", "params": {"min": -120.0, "max": -20.0}}
```

#### `tx.configure` & `tx.setArmed` (ITU-R1 interlock rejection example)
```json
// Out-of-band TX frequency in ITU-R1 (Spain) is allowed to configure but flagged bandAllowed=false
{"id": 10, "method": "tx.configure", "params": {"freqHz": 147000000.0, "mode": "CW", "cwWpm": 20}}
// Arming an out-of-band frequency fails closed
{"id": 11, "method": "tx.setArmed", "params": {"armed": true}}
// Response
{"id": 11, "ok": false, "error": "TX frequency outside legal ITU band"}
```

#### Error Responses
```json
// Malformed JSON
{"id": null, "ok": false, "error": "invalid JSON: ..."}
// Unknown method or invalid params
{"id": 99, "ok": false, "error": "unknown or invalid RPC method"}
```

### 4.2 Wave 9 `serve.rs` Dispatch Coverage (41 `BridgeRpcCall` Variants)

| Status in `serve.rs` | Methods |
| :--- | :--- |
| **Exhaustively handled (41/41)** *(compiler-enforced, zero catch-all fallthrough stubs)* | `bridge.ping`, `engine.getState`, `tuner.setFrequency`, `source.select`, `source.start`, `source.stop`, `source.getSchema`, `source.setParams`, `source.refreshDevices`, `audio.configure`, `frontend.configure`, `fft.setRange`, `decoders.list`, `decoders.setEnabled`, `decoders.activate`, `rigctl.getStatus`, `rigctl.setEnabled`, `tx.getStatus`, `tx.setArmed`, `tx.configure`, `tx.setPtt`, `tx.sendCw`, `vfo.create`, `vfo.remove`, `vfo.select`, `vfo.setOffset`, `vfo.setBandwidth`, `radio.setMode`, `radio.setBandwidth`, `radio.setSquelch`, `radio.setDeemphasis`, `radio.setDsp`, `recorder.start`, `recorder.stop`, `replay.configure`, `replay.dumpLast`, `sigmf.start`, `sigmf.stop`, `sigmf.load`, `aprs.igate.getStatus`, `aprs.igate.configure` |

> Note: `tx.*` enforces RX-only default and loopback-only `TxSafetyInterlock` (`check_tx_loopback_ready`) in `SimDevice` serve mode (`backend` is pinned to `"loopback"`). `decoders.list` returns the 13 registered IDs from `DecoderRegistry`: `adsb`, `ais`, `aprs`, `acars`, `cw`, `dmr`, `ft8`, `ft4`, `lora`, `pocsag`, `vor`, `noaa-apt`, `meteor-lrpt`. Workspace tests: **208/208 passing** (`cq-sentinel` 36 tests).

---

## History (receive-only)

`history.query` takes optional `sinceMs`, `untilMs`, `kind` (`messages`, `signals`, `pictures`, `coverage`) and `limit` (50, at most 500) and answers with `monitored`, `monitoredDecoders`, the lists (newest first) and `lastPicture`. Messages have the fields of a `decoder.frame` event plus `context`.

```json
{"id": 12, "method": "history.query", "params": {"kind": "messages", "limit": 100}}
{"id": 13, "method": "history.picture"}
```

`history.picture` answers `{"frames": N, "picture": {...}}` and then sends the `N` kept `SIMG` frames, byte for byte as they were first sent, to that client only.

---

## 5. `rigctl` TCP `:4532` Smoke Commands

Default bind: `127.0.0.1:4532` (`--rigctl-host`, `--rigctl-port`, disable with `--no-rigctl`). Line-delimited ASCII protocol (`crates/cq-protocol/src/rigctl.rs`).

| Command (short / long) | Response Wire Format | Notes |
| :--- | :--- | :--- |
| `f` / `\get_freq` | `<hz>\n` | Returns rounded `center_freq_hz` |
| `F <hz>` / `\set_freq <hz>` | `RPRT 0\n` | Updates shared `center_freq_hz` (visible in `engine.getState`) |
| `m` / `\get_mode` | `<mode>\n<passband_hz>\n` | Default `NFM\n12500\n` |
| `M <MODE> <PB>` / `\set_mode <MODE> <PB>` | `RPRT 0\n` | Updates `radio.mode` and `radio.bandwidth` (if `PB > 0`) |
| `M ?` / `\set_mode ?` | `FM WFM AM SAM USB LSB CW\n` | Supported modes list |
| `v` / `\get_vfo` | `<vfo>\n` | Returns `selected_vfo` (default `Radio`) |
| `V <vfo>` / `\set_vfo <vfo>` | `RPRT 0\n` | Sets `selected_vfo` |
| `V ?` / `\set_vfo ?` | `VFOA\n` | Query VFOs |
| `\chk_vfo` / `chk_vfo` | `CHKVFO 0\n` | Single-VFO Hamlib response |
| `s` / `\get_split_vfo` | `0\nVFOA\n` | Split disabled |
| `S <0\|1> <vfo>` / `\set_split_vfo` | `RPRT 0\n` | Accepted no-op |
| `l STRENGTH` / `\get_level STRENGTH` | `-45.00\n` | Fixed placeholder in Wave 3 sim mode |
| `l SQL` / `\get_level SQL` | `<val:.2>\n` | Returns `radio.squelch_level` (default `-60.00`) |
| `L SQL <val>` / `\set_level SQL <val>` | `RPRT 0\n` | Updates `radio.squelch_level` |
| `\get_powerstat` | `<0\|1>\n` | Mirrors `state.running` |
| `\dump_state` | Hamlib dump lines | Protocol v1/v2 capability stub |
| `AOS` / `\recorder_start` | `RPRT 0\n` | Sets `recorder.active = true` |
| `LOS` / `\recorder_stop` | `RPRT 0\n` | Sets `recorder.active = false` |
| `\start` / `\stop` | `RPRT 0\n` | Sets `state.running` `true` / `false` |
| `q` / `\quit` | *(closes TCP socket)* | Clean disconnect |
| *(parse error)* | `RPRT -1\n` | Invalid/unknown line |

### Copy-Paste Smoke Test

```bash
printf 'F 145500000\nf\n\\chk_vfo\nM FM 12500\nm\nl SQL\n\\get_powerstat\nq\n' | nc -N 127.0.0.1 4532
```

Expected output (with `state.running == true` and default squelch `-60.0`):

```text
RPRT 0
145500000
CHKVFO 0
RPRT 0
FM
12500
-60.00
1
```

---

## 6. `session.json` Discovery Schema

Defined by `SessionInfo` in [`crates/cq-sentinel/src/mcp.rs`](../../crates/cq-sentinel/src/mcp.rs) (`#[serde(rename_all = "camelCase")]`). Written on startup by `cq-sentinel serve` (and printed to stdout as a single JSON line when `--json` is passed).

### File Path Resolution (`default_session_path`)

1. If `XDG_RUNTIME_DIR` is set: `$XDG_RUNTIME_DIR/cq-sentinel/session.json`.
2. Fallback: `<std::env::temp_dir()>/cq-sentinel/session.json` (override anytime via `--session <path>`).

### Exact Field Specification

| Field | Type | Required | Description |
| :--- | :--- | :---: | :--- |
| `version` | `string` | Yes | Crate version from `CARGO_PKG_VERSION` (currently `"0.1.0-alpha.2"`) |
| `pid` | `u32` | Yes | OS process ID of the `cq-sentinel serve` process |
| `wsUrl` | `string` | Yes | WebSocket URL, e.g. `"ws://127.0.0.1:5259"` |
| `wsPort` | `u16` | Yes | Bound TCP port for WebSocket bridge |
| `rigctlPort` | `u16` | No | Bound TCP port for `rigctl` (omitted when `--no-rigctl`) |
| `thinStream` | `bool` | Yes | Whether binary frames are wrapped in `BinaryFrameHeader` |
| `safetyMode` | `string` | Yes | `McpSafetyMode`: `"rx_only"` (default, enforced by `serve`) or `"loopback_tx"` |

### Sample `session.json`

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
